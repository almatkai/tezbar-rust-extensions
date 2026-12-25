"""Protocol tests for the fun-02 lane. Run through tools/remote.py.

Every request goes to a local server, the chat too. Clipboard, paste, dialogs, sound, menu bar and
the web browser are synthetic, and so are all people in the answers.
"""
import base64
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from datetime import date, datetime, timedelta, timezone
import hashlib
from itertools import islice, product
import json
from pathlib import Path
import re
import socketserver
import struct
import sys
from threading import Thread
import time
from urllib.parse import parse_qs
from uuid import uuid4

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import FakeTools, Port, action, items, mac_only, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
NOWHERE = "http://127.0.0.1:9"
DESK = {"host.shell.open": True, "host.clipboard.write": True, "host.clipboard.pasteText": True,
        "host.settings.open": True}


# --- helpers ---

def start(slug, data, origin=None, env=None, **effects):
    """An extension with a synthetic desktop. `effects` are extra host calls, with _ for the dot."""
    extra = {"host." + name.replace("_", "."): value for name, value in effects.items()}
    return Port(BINS, LANE, slug, data, {**DESK, **extra}, origin, env)


def props(view):
    return view["root"]["props"]


def shown(view):
    return json.dumps(view["root"], ensure_ascii=False)


def row(view, title, kind="List.Item"):
    found = [item for item in items(view, kind) if item["title"] == title]
    assert found, f"No row {title!r} in {titles(view, kind)}"
    return found[0]


def press(port, session, view, title, on=None, /, **values):
    """Presses an action of `view`, which has to be the last one drawn: every drawing has new ids."""
    return port.act(session, action(view, title, on and row(view, on)), **values)


def back(port, session, view):
    return port.act(session, props(view)["backActionId"])


def choose(port, session, view, value):
    return port.act(session, props(view)["searchBarAccessory"]["props"]["actionId"], value=value)


def ids(view):
    return [a["id"] for a in view["actions"]]


def offers(view, title=None):
    names = {a["id"]: a["title"] for a in view["actions"]}
    return [names[key] for key in (row(view, title)["actionIds"] if title else names)]


def message(view):
    empty = items(view, "List.EmptyView")
    assert empty, view
    return f"{empty[0]['title']}: {empty[0]['description']}"


def fields(view):
    return {n["props"]["id"]: n["props"] for n in nodes(view["root"]) if n["type"].startswith("Form.") and "id" in n["props"]}


def facts(view, title=None):
    """Titles of a metadata panel with their text, tags or address; of one row if `title` is given."""
    root = view["root"]
    if title:
        root = next(n for n in nodes(root) if n["type"] == "List.Item" and n["props"]["title"] == title)
    out = {}
    for node in nodes(root):
        if ".Metadata." in node["type"] and node["props"].get("title"):
            tags = [tag["props"]["text"] for tag in node.get("children") or []]
            out[node["props"]["title"]] = tags or node["props"].get("target") or node["props"]["text"]
    return out


def beside(view, title):
    """The small texts at the end of a row."""
    return [part["text"] for part in row(view, title)["accessories"]]


def text(view):
    return props(view)["markdown"]


def panel(view, title):
    """The text next to a row."""
    found = next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"].startswith(title))
    return found["children"][0]["props"]["markdown"]


def fills(markdown):
    """The colours of all rectangles in the pictures of a text. The app has no fonts for pictures."""
    drawn = "".join(base64.b64decode(code).decode() for code in re.findall(r"data:image/svg\+xml;base64,([^)]+)\)", markdown))
    assert drawn and "<text" not in drawn, markdown
    return re.findall(r'<rect [^>]*fill="(#\w+)"', drawn)


def notice(reply):
    return " ".join(effect.get("title") or "" for effect in reply.get("effects") or [])


def sent(port, method):
    return [params for name, params in port.calls if name == "host." + method]


def opened(port):
    return [params["target"] for params in sent(port, "shell.open")]


def copied(port):
    return sent(port, "clipboard.write")[-1]["text"]


def saved(data, name):
    return json.loads((Path(data) / name / "storage.json").read_text(encoding="utf-8"))


def save(data, name, value):
    path = Path(data) / name / "storage.json"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(value), encoding="utf-8")


def together(data, *parts):
    """Runs parts that wait for a clock at the same time, each with its own folder."""
    with ThreadPoolExecutor(len(parts)) as pool:
        for done in [pool.submit(part, data / part.__name__) for part in parts]:
            done.result()


BROKEN = [(500, "down"), (429, "slow down"), (404, "gone"), (403, "no"), (200, "<html>not data</html>"), (200, {"odd": 1})]


def recovers(slug, command, data, good, expected, *, broken=BROKEN, again="Refresh", failure="Could not load", **options):
    """Every kind of failure is readable and keeps its action, and that action recovers from it."""
    failing = {"now": broken[0]}
    with web(lambda *call: failing["now"] or good(*call)) as (origin, _), start(slug, data, origin) as port:
        session, view = port.open(command, **options)
        for answer in broken:
            failing["now"] = answer
            view = press(port, session, view, again)
            assert failure in message(view) and "<html>" not in message(view), (answer, view)
        failing["now"] = None
        view = press(port, session, view, again)
        assert expected in shown(view), view
    with start(slug, data / "offline", NOWHERE) as port:
        session, view = port.open(command, **options)
        assert "Could not reach the service" in message(view), view


# --- evil-insult ---

def insults(method, host, path, query, headers, body):
    if host == "evilinsult.com" and path == "/generate_insult.php" and query == "lang=en&type=json":
        return 200, {"number": "7", "language": "en", "insult": "You are &quot;kind&quot; &amp; *late*", "created": "2026-12-25 05:48:29",
                     "shown": "315", "createdby": "", "active": "1", "comment": "Жук"}
    return 404, ""


def test_insults_are_shown_copied_and_pasted(data):
    with web(insults) as (origin, seen), start("evil-insult", data, origin) as port:
        session, view = port.open("generate-evil-insult")
        assert text(view) == '## "You are "kind" \\& \\*late\\*"'
        assert facts(view) == {"Number": "7", "Date": "2026-12-25 05:48:29", "Comment": "Жук"}
        press(port, session, view, "Copy Insult")
        press(port, session, view, "Paste Insult in Active App")
        assert copied(port) == sent(port, "clipboard.pasteText")[0]["text"] == 'You are "kind" & *late*'
        press(port, session, view, "Generate New Insult")
        sent_headers = {name.lower(): value for name, value in seen[0][4].items()}
        assert len(seen) == 2 and sent_headers["user-agent"] == "Tezbar-Extension/0.1"
    recovers("evil-insult", "generate-evil-insult", data / "failing", insults, "kind")


# --- jokes ---

def joke(number, **parts):
    return {"category": "Pun", "type": "single", "joke": f"Joke {number}", "flags": {}, "id": number, "safe": True, "lang": "en", **parts}


def jokes(method, host, path, query, headers, body):
    asked = parse_qs(query, keep_blank_values=True)
    if host != "v2.jokeapi.dev" or "safe-mode" not in asked:
        return 404, ""
    if path == "/joke/Christmas":
        return 400, {"error": True, "internalError": False, "code": 106, "message": "No matching joke found",
                     "causedBy": ["No jokes *fit*."], "additionalInfo": "Try others.", "timestamp": 1_798_000_000_000}
    if int(asked.get("amount", ["1"])[0]) > 1:
        return 200, {"error": False, "amount": 2, "jokes": [joke(5, type="twopart", setup="Why?\nReally?", delivery="[So](x)!"), joke(9)]}
    return 200, {"error": False, **joke(3)}


def test_jokes_come_alone_or_in_a_list(data):
    with web(jokes) as (origin, seen), start("jokes", data, origin) as port:
        session, view = port.open("get-jokes", arguments={"category": "Any"})
        assert text(view) == "Joke 3" and notice(view) == "Fetched 1 joke" and seen[0][2:4] == ("/joke/Any", "format=json&safe-mode")
        assert facts(view) == {"Category": ["Pun"], "Type": "single", "ID": "3", "Language": ["en"]}
        press(port, session, view, "Copy Joke to Clipboard")
        assert copied(port) == "Joke 3"
        press(port, session, view, "Get New Jokes")
        session, view = port.open("get-jokes", arguments={"category": "Pun", "type": "twopart", "amount": "2"})
        assert seen[-1][2:4] == ("/joke/Pun", "format=json&amount=2&type=twopart&safe-mode") and len(seen) == 3
        assert titles(view) == ["5", "9"] and notice(view) == "Fetched 2 jokes"
        assert panel(view, "5") == "Why?  \nReally?\n\n---\n\n\\[So\\]\\(x\\)\\!"
        press(port, session, view, "Copy Joke to Clipboard", "5")
        assert copied(port) == "Why?\nReally?\n[So](x)!"
        # A value that is not in the menu never reaches the address.
        port.open("get-jokes", arguments={"category": "../info", "type": "&x", "amount": "11"})
        assert seen[-1][2:4] == ("/joke/Any", "format=json&safe-mode")


def test_jokes_explain_refusals_and_recover(data):
    with web(jokes) as (origin, _), start("jokes", data, origin) as port:
        _, view = port.open("get-jokes", arguments={"category": "Christmas"})
        assert view["title"] == "Error" and "- No jokes \\*fit\\*\\." in text(view) and notice(view) == "No matching joke found"
        assert facts(view)["Code"] == "106" and facts(view)["Internal Error"] == "No" and "2026" in facts(view)["Time"]
        assert offers(view) == ["Get New Jokes"]
    recovers("jokes", "get-jokes", data / "failing", jokes, "Joke 3", arguments={"category": "Any"})


# --- findnearby ---

def test_places_are_searched_on_the_map(data):
    maps = "https://www.google.com/maps/search/?api=1&query="
    with start("findnearby", data, navigation_popToRoot={"status": "accepted"}) as port:
        session, view = port.open("index")
        assert list(fields(view)) == ["origin", "placetype"] and fields(view)["placetype"]["defaultValue"] == "cafe"
        press(port, session, view, "Open in Browser", origin="curloc", placetype="park")
        assert opened(port) == [maps + "park"] and sent(port, "navigation.popToRoot")[0]["clearSearch"] is True
        view = port.act(session, fields(view)["origin"]["actionId"], value="custom")
        assert list(fields(view)) == ["origin", "originAddress", "placetype"]
        press(port, session, view, "Copy to Clipboard", origin="custom", originAddress="Жук & 1#", placetype="thai restaurant")
        assert copied(port) == maps + "thai+restaurant+in+%D0%96%D1%83%D0%BA+%26+1%23"
        assert list(fields(port.act(session, fields(view)["origin"]["actionId"], value="curloc"))) == ["origin", "placetype"]
    with start("findnearby", data / "refused", shell_open=False) as port:
        session, view = port.open("index")
        port.act(session, action(view, "Open in Browser"), placetype="cafe", error="could not open")


# --- ipa-translator ---

WORDS = {
    "EN_dictionary": {"hello": "/həˈloʊ/", "x": "ks", "a": "ə"},
    "EN_dictionary-no-accents": {"hello": "/həloʊ/"},
    "DA_dictionary": {"rød": "ʁœðˀ"},
    "SV_dictionary": {"sju": "ɧʉː"},
    "CZ_dictionary": {"řeka": "r̝ɛka"},
}


def dictionaries(method, host, path, query, headers, body):
    name = path.rsplit("/", 1)[1].removesuffix(".json")
    if host != "raw.githubusercontent.com" or "/ipa-translator/assets/data/" not in path or name not in WORDS:
        return 404, ""
    # Some words are there twice; the first one counts.
    return 200, [{"o": word, "i": sounds} for word, sounds in WORDS[name].items()] + [{"o": "hello", "i": "no"}]


def notes(view):
    return {item["title"]: item["text"] for item in items(view, "Form.Description")}


def types(port, session, view, words):
    return port.act(session, fields(view)["textarea"]["actionId"], value=words)


def test_texts_are_written_in_the_phonetic_alphabet(data):
    with web(dictionaries) as (origin, seen), start("ipa-translator", data, origin) as port:
        session, view = port.open("english-to-ipa")
        port.act(session, action(view, "Copy Translated IPA"), error="no text yet")
        view = types(port, session, view, "Hello, Xa? b!")
        assert notes(view)["Translated IPA"] == "/həˈloʊ/ ks ə b" and "value" not in fields(view)["textarea"]
        assert notes(view)["Not found in dictionary"] == "These words are not in the dictionary: xa, b"
        press(port, session, view, "Copy Translated IPA")
        assert copied(port) == "/həˈloʊ/ ks ə b"
        press(port, session, view, "Copy Original Text")
        assert copied(port) == "Hello, Xa? b!" and len(seen) == 1
        view = port.act(session, fields(view)["accents"]["actionId"], value=False)
        assert notes(view)["Translated IPA"] == "/həloʊ/ x a b" and fields(view)["accents"]["value"] is False
        for command, words, sounds in [("danish-to-ipa", "RØD", "ʁœðˀ"), ("swedish-to-ipa", "sju", "ɧʉː"), ("czech-to-ipa", "Řeka", "r̝ɛka")]:
            session, view = port.open(command)
            assert "accents" not in fields(view)
            view = types(port, session, view, words)
            assert notes(view)["Translated IPA"] == sounds and "Not found in dictionary" not in notes(view), view
        assert len(seen) == 5
    # The dictionaries are kept, and a damaged one is loaded again.
    with start("ipa-translator", data, NOWHERE) as port:
        session, view = port.open("danish-to-ipa")
        assert notes(types(port, session, view, "rød"))["Translated IPA"] == "ʁœðˀ"
    (data / "DA_dictionary.json").write_text('[{"o": "r', encoding="utf-8")
    with web(dictionaries) as (origin, seen), start("ipa-translator", data, origin) as port:
        session, view = port.open("danish-to-ipa")
        assert notes(types(port, session, view, "rød"))["Translated IPA"] == "ʁœðˀ" and len(seen) == 1


def test_dictionaries_that_do_not_load_can_be_tried_again(data):
    recovers("ipa-translator", "english-to-ipa", data, dictionaries, "Translated IPA")


# --- snapzy ---

SNAPZY = {
    "capture-fullscreen": "capture/fullscreen", "capture-area": "capture/area", "capture-application": "capture/application",
    "capture-active-window": "capture/active-window", "capture-area-annotate": "capture/area-annotate",
    "capture-scrolling": "capture/scrolling", "capture-ocr": "capture/ocr", "capture-object-cutout": "capture/object-cutout",
    "record-screen": "record/screen", "record-application": "record/application", "open-annotate": "open/annotate",
    "open-video-editor": "open/video-editor", "open-cloud-uploads": "open/cloud-uploads", "open-capture-history": "open/history",
    "show-shortcuts": "show/shortcuts", "open-settings": "settings",
}


@mac_only
def test_snapzy_gets_its_links(data):
    with start("snapzy", data, apps_list=[{"name": "Notes"}, {"name": "Snapzy"}], window_visibility=True) as port:
        assert {command["name"] for command in port.manifest["commands"]} == set(SNAPZY)
        for command, link in SNAPZY.items():
            port.open(command)
            assert opened(port)[-1] == "snapzy://" + link
            # Tezbar is out of the picture before Snapzy takes it.
            assert [name for name, _ in port.calls[-2:]] == ["host.window.visibility", "host.shell.open"]
        assert sent(port, "window.visibility")[0] == {"visible": False}


@mac_only
def test_snapzy_is_offered_when_it_is_missing(data):
    say = {"response": 0}
    with start("snapzy", data, apps_list=[{"name": "Notes"}], dialog_confirm=lambda _: dict(say)) as port:
        assert "not installed" in json.dumps(port.open("capture-area")[1]) and not opened(port)
        say["response"] = 1
        port.open("capture-area")
        assert opened(port) == ["https://snapzy.app/"], opened(port)
    with start("snapzy", data / "refused", apps_list=[{"name": "Snapzy"}], window_visibility=True, shell_open=False) as port:
        port.open("capture-area", error="could not reach Snapzy")


# --- thock ---

PACKS = [
    {"id": "b-red", "name": "Red", "brand": "Beta", "author": "Ada", "category": "keyboard"},
    {"id": "a-blue", "name": "Blue", "brand": "Alpha", "author": "Bo", "category": "keyboard"},
    {"id": "click", "name": "Click", "brand": "Alpha", "author": "Bo", "category": "mouse"},
    {"id": "--help", "name": "Odd", "brand": "Alpha", "author": "Bo", "category": "keyboard"},
]


def thock_cli(data):
    return FakeTools(data, **{"thock-cli": f"if sys.argv[1] == 'ls': print({json.dumps(json.dumps(PACKS))})"})


@mac_only
def test_thock_is_switched_and_gets_a_sound_pack(data):
    tools = thock_cli(data)
    with start("thock", data, env=tools.env) as port:
        assert "now enabled" in json.dumps(port.open("toggleThock")[1]) and "now disabled" in json.dumps(port.open("toggleThock")[1])
        assert tools.calls() == [["thock-cli", "set-enabled", "true"], ["thock-cli", "set-enabled", "false"]]
        session, view = port.open("switchKey")
        assert titles(view) == ["Blue", "Red"] and titles(view, "List.Section") == ["Alpha", "Beta"]
        assert titles(port.search(session, "RE")) == ["Red"]
        view = port.search(session, "")
        view = press(port, session, view, "Select", "Red")
        assert notice(view) == "Selected Red from Beta (Ada)" and beside(view, "Red") == ["Selected"] and beside(view, "Blue") == []
        assert ["thock-cli", "set-soundpack", "b-red"] in tools.calls()
    with start("thock", data, env=tools.env) as port:
        session, view = port.open("switchKey")
        assert beside(view, "Red") == ["Selected"]
        tools.put("thock-cli", "print('Error: pipe not found'); sys.exit(1)")
        port.act(session, action(view, "Select", row(view, "Blue")), error="Thock is not running")
        view = press(port, session, view, "Refresh")
        assert "Thock is not running" in message(view)
        port.open("toggleThock", error="Thock is not running")
        tools.put("thock-cli", "print('[]')")
        assert "No sound packs" in message(press(port, session, view, "Refresh"))


@mac_only
def test_thock_tells_how_to_get_its_tool(data):
    with start("thock", data, env=FakeTools(data).env) as port:
        port.open("toggleThock", error="brew install")
        assert "brew install" in message(port.open("switchKey")[1])


# --- simon ---

LIT = {"#FFD9D9", "#D6F7DB", "#D6E8FF", "#FFF6CC"}
COLOURS = ["Red", "Green", "Blue", "Yellow"]
ACCEPTED = {"status": "accepted"}


def sounds(method, host, path, query, headers, body):
    found = re.fullmatch(r"/raycast/extensions/\w+/extensions/simon/assets/sound(Red|Green|Blue|Yellow)\.mp3", path)
    return (200, b"ID3" + found[1].encode()) if host == "raw.githubusercontent.com" and found else (404, "")


def lights(view):
    return {item["title"] for item in items(view, "Grid.Item") if item["content"]["color"] in LIT}


def watch(port, session, view, seconds=30):
    """Looks on until it is the player's turn. Returns the colours in their order and the last view."""
    order, before, end = [], lights(view), time.monotonic() + seconds
    while time.monotonic() < end:
        now = lights(view)
        order += sorted(now - before)
        before = now
        if ids(view):
            return order, view
        time.sleep(0.02)
        drawn = port.refresh(session)
        view = drawn if drawn["mode"] == "view" else view
    raise AssertionError(f"The turn did not come: {view}")


def simon_with_sounds(data):
    with web(sounds) as (origin, seen), start("simon", data, origin, audio_play=ACCEPTED) as port:
        session, view = port.open("index")
        assert offers(view) == ["Start Game"] and "same order" in text(view) and not seen
        view = port.act(session, "start")
        assert titles(view, "Grid.Item") == COLOURS and offers(view) == [] and "level 1, watch" in view["title"] and len(seen) == 4
        heard, last = [], []
        for level in (1, 2):
            order, view = watch(port, session, view)
            assert len(order) == level and order[:level - 1] == last and "your turn" in view["title"], (order, last)
            heard += order
            last = order
            for colour in order:
                view = port.act(session, f"pick-{COLOURS.index(colour)}")
                assert colour in lights(view)
                heard.append(colour)
        # The app was asked for new pictures; nobody else would draw the flashes.
        assert len(port.events) >= 8
        order, view = watch(port, session, view)
        assert len(order) == 3 and order[:2] == last
        heard += order
        assert [Path(call["path"]).name for call in sent(port, "audio.play")] == [f"play-simon-{colour.lower()}.mp3" for colour in heard]
        assert (data / f"play-simon-{heard[0].lower()}.mp3").read_bytes() == b"ID3" + heard[0].encode()
        view = port.act(session, f"pick-{(COLOURS.index(order[0]) + 1) % 4}")
        assert offers(view) == ["Play Again"] and notice(view) == "You made it to level 3. Better luck next time!"
        # A key that was pressed just before the end does nothing any more.
        assert offers(port.act(session, "pick-0")) == ["Play Again"]
        assert offers(port.act(session, "again")) == ["Start Game"]
        port.dispose(session)
    # The sounds are kept.
    with start("simon", data, NOWHERE, audio_play=ACCEPTED) as port:
        session, _ = port.open("index")
        assert not notice(port.act(session, "start"))


def simon_without_sounds(data):
    with web(sounds) as (origin, seen), start("simon", data, origin) as port:
        session, _ = port.open("index", preferences={"enableSounds": False})
        assert len(watch(port, session, port.act(session, "start"))[0]) == 1 and not seen
    old = start("simon", data, NOWHERE)
    old.features = []
    with old as port:
        session, _ = port.open("index")
        assert not notice(port.act(session, "start"))
    with web(lambda *_: (200, "<html>")) as (origin, _), start("simon", data, origin) as port:
        session, _ = port.open("index")
        view = port.act(session, "start")
        assert "Playing without sounds" in notice(view) and len(watch(port, session, view)[0]) == 1


# --- hidden-icons ---

def odd_cell(view):
    cells = items(view, "Grid.Item")
    count = Counter(cell["content"] for cell in cells)
    assert len(cells) == 32 and sorted(count.values()) == [1, 31], count
    return next(at for at, cell in enumerate(cells) if count[cell["content"]] == 1), min(count, key=count.get)


def hidden_icons(data):
    say = {"response": 0}
    with start("hidden-icons", data) as port:
        session, view = port.open("find-hidden-icon", preferences={"allCountDownTime": "5"})
        assert offers(view) == ["Start Game", "Score History", "Open Extension Preferences"] and "in 5 seconds" in props(view)["searchBarPlaceholder"]
        view = choose(port, session, view, "Hard")
        assert props(view)["searchBarAccessory"]["props"]["value"] == "Hard"
        view = press(port, session, view, "Start Game")
        for score in range(3):
            place, icon = odd_cell(view)
            assert offers(view)[0].startswith(f"Find {icon}   Score: {score}   Time left: "), offers(view)[0]
            view = port.act(session, f"cell-{place}")
            assert odd_cell(view)[0] != place
        place, _ = odd_cell(view)
        view = port.act(session, f"cell-{(place + 1) % 32}")
        assert "Score: 3 " in offers(view)[0]
        port.act(session, "settings")
        assert sent(port, "settings.open")
        end = time.monotonic() + 20
        while view["root"]["type"] == "Grid" and time.monotonic() < end:
            time.sleep(0.1)
            drawn = port.refresh(session)
            view = drawn if drawn["mode"] == "view" else view
        assert "Your Score" in text(view) and "Hard Mode" in text(view) and notice(view) == "New record in Hard mode: 3" and len(port.events) >= 4
        assert facts(view) == {"Highest scores": "", "Easy Mode": "0", "Medium Mode": "0", "Hard Mode": "3", "Hell Mode": "0"}
        assert port.refresh(session)["mode"] == "unchanged"
        assert "Start Game" in offers(back(port, session, view))
    with start("hidden-icons", data, dialog_confirm=lambda _: dict(say)) as port:
        session, view = port.open("find-hidden-icon")
        assert props(view)["searchBarAccessory"]["props"]["value"] == "Hard" and "in 30 seconds" in props(view)["searchBarPlaceholder"]
        view = press(port, session, view, "Score History")
        assert facts(view)["Hard Mode"] == "3" and press(port, session, view, "Clear History Score")["mode"] == "unchanged"
        say["response"] = 1
        assert facts(press(port, session, view, "Clear History Score"))["Hard Mode"] == "0" and len(sent(port, "dialog.confirm")) == 2
        assert saved(data, "scores")["best"]["Hard"] == 0


def test_games_that_follow_a_clock(data):
    together(data, simon_with_sounds, simon_without_sounds, hidden_icons)


# --- virtual-pet ---

HOUR = 3_600_000
TRAY = {"tray_set": True, "tray_remove": True, "background_retain": {"retained": True}, "background_release": {"retained": False},
        "window_launchCommand": True}


def pet(hours=0.0, **values):
    now = int(time.time() * 1000)
    return {"pet": {"key": "cat", "hunger": 50, "happiness": 50, "energy": 50, "health": 50, "cleanliness": 50,
                    "adopted": now - 72 * HOUR, "lastUpdated": now - int(hours * HOUR), **values}}


def percents(view):
    return [facts(view)[name].split("%")[0] for name in ("Hunger", "Happiness", "Energy", "Cleanliness", "Health")]


def test_a_pet_is_adopted_and_looked_after(data):
    say = {"response": 0}
    with start("virtual-pet", data, dialog_confirm=lambda _: dict(say)) as port:
        session, view = port.open("index")
        assert titles(view, "Grid.Item") == ["Fox", "Red Panda", "Ferret", "Octopus", "Pig", "Cat"]
        view = port.act(session, action(view, "Adopt 'Fox'"))
        assert "your pet, Fox" in text(view) and percents(view) == ["100"] * 5 and facts(view)["Hunger"] == "100% (Perfect)"
        assert offers(view) == ["Feed", "Play", "Clean", "Rest", "Refresh Status", "Adopt New Pet"]
        view = press(port, session, view, "Play")
        assert percents(view) == ["90", "100", "80", "95", "100"] and notice(view) == "Playing successful!"
        assert press(port, session, view, "Adopt New Pet")["mode"] == "unchanged"
        say["response"] = 1
        assert len(titles(press(port, session, view, "Adopt New Pet"), "Grid.Item")) == 6 and saved(data, "pet") == {}


def test_a_pet_keeps_its_values_heals_and_sleeps(data):
    save(data, "pet", pet())
    with start("virtual-pet", data) as port:
        session, view = port.open("index")
        assert percents(view) == ["50"] * 5 and facts(view)["Adopted"] == "3 days ago" and "Recovering" in facts(view)["Status"]
        view = press(port, session, view, "Feed")
        assert percents(view) == ["80", "50", "55", "45", "50"]
        view = press(port, session, view, "Clean")
        assert percents(view) == ["80", "55", "55", "80", "50"]
        view = press(port, session, view, "Heal")
        assert percents(view) == ["100", "75", "75", "80", "100"] and "Heal" not in offers(view)
        asleep = press(port, session, view, "Rest")
        assert offers(asleep) == ["Wake Up", "Refresh Status", "Adopt New Pet"] and re.search(r"Sleeping \((59|60) min left\)", str(facts(asleep)["Status"]))
        view = press(port, session, asleep, "Wake Up")
        # The mood drops by 20 points, or by 19 if a moment has passed.
        woken = percents(view)
        assert woken in (["100", "55", "80", "80", "100"], ["100", "56", "80", "80", "100"]) and "groggy" in notice(view), woken
    with start("virtual-pet", data) as port:
        assert percents(port.open("index")[1]) == woken
    save(data, "pet", pet(hours=2, hunger=90, happiness=90, energy=90, health=90, cleanliness=90))
    with start("virtual-pet", data) as port:
        session, view = port.open("index")
        assert percents(press(port, session, view, "Refresh Status")) == ["70", "76", "80", "78", "100"]
    save(data, "pet", pet(energy=20))
    with start("virtual-pet", data) as port:
        session, view = port.open("index")
        port.act(session, action(view, "Play"), error="too tired to play")
        assert saved(data, "pet")["pet"]["happiness"] == 45
    # A pet with odd values is none, and no reason to end.
    for damaged in ({"pet": {"key": "dragon"}}, {"pet": 5}):
        save(data, "pet", damaged)
        with start("virtual-pet", data) as port:
            assert len(titles(port.open("index")[1], "Grid.Item")) == 6
    # A file that is no store at all is never written over; the reason is shown instead.
    save(data, "pet", [])
    with start("virtual-pet", data) as port:
        port.open("index", error="could not be read")
        assert saved(data, "pet") == []


def entries(port):
    return [item["title"] for item in sent(port, "tray.set")[-1]["items"]]


def entry(port, title):
    return next(item["id"] for item in sent(port, "tray.set")[-1]["items"] if item["title"] == title)


def click(port, title):
    return port.request("background.event", resourceId="menu-bar", actionId=entry(port, title))


def drawn_again(port, before):
    """Serves the extension until it has drawn its menu once more by itself."""
    while len(sent(port, "tray.set")) <= before:
        frame = port._frame(30)
        if frame["type"] == "request":
            port._serve(frame)


def test_the_pet_lives_in_the_menu_bar(data):
    save(data, "pet", pet(hunger=30))
    with start("virtual-pet", data, **TRAY) as port:
        _, reply = port.open("menu-bar")
        assert "Your pet is now in the" in json.dumps(reply) and sent(port, "background.retain")[0]["key"] == "menu-bar"
        assert {"Hunger: 30%", "Warnings", "❗ Hungry", "Feed", "Play", "Clean", "Put to Sleep", "Heal", "Open Full View"} <= set(entries(port)), entries(port)
        assert sent(port, "tray.set")[-1]["tooltip"].startswith("Cat ")
        old = entry(port, "Feed")
        click(port, "Feed")
        assert "Hunger: 60%" in entries(port) and "❗ Hungry" not in entries(port)
        port.request("background.event", resourceId="menu-bar", actionId=old, error="no longer available")
        click(port, "Put to Sleep")
        assert "Feed" not in entries(port) and re.search(r"Sleeping \((59|60) min remaining\)", str(entries(port)))
        click(port, "Wake Up Early")
        assert "Feed" in entries(port)
        click(port, "Open Full View")
        assert sent(port, "window.launchCommand") == [{"commandName": "index", "launchContext": {}}]
        # What happens in the window is seen in the menu.
        session, view = port.open("index")
        before = len(sent(port, "tray.set"))
        press(port, session, view, "Clean")
        drawn_again(port, before)
        assert "Cleanliness: 80%" in entries(port), entries(port)
    # After a restart the app hands the lease back, and the menu returns.
    save(data, "pet", {})
    with start("virtual-pet", data, **TRAY) as port:
        port.request("background.activate", key="menu-bar", data={})
        drawn_again(port, 0)
        assert entries(port)[0] == "Adopt a Pet" and sent(port, "tray.set")[-1]["tooltip"] == "No Pet"
        click(port, "Remove This Item")
        assert sent(port, "tray.remove") == [{"resourceId": "menu-bar"}] and sent(port, "background.release")
        port.request("background.activate", key="other", data={}, error="Unknown background key")
    with start("virtual-pet", data, **{**TRAY, "background_retain": {"retained": False}}) as port:
        port.open("menu-bar", error="could not keep the menu running")
        assert sent(port, "tray.remove"), "A menu without its lease would freeze"


# --- wordle ---

LISTED = ["".join(letters) for letters in islice(product("bcdfg", repeat=5), 598)] + ["crane", "slate"]
GRAY, GREEN = "#55595E", "#5B9E56"


def word_lists(method, host, path, query, headers, body):
    if host == "raw.githubusercontent.com" and re.fullmatch(r"/raycast/extensions/\w+/extensions/wordle/src/constants/words/(en-US|de-DE)\.ts", path):
        return 200, "export const WORDS = [\n" + "".join(f'  "{word}",\n' for word in LISTED) + "];\n"
    return 404, ""


def word_of(day, words):
    """The word of a day as the original finds it, written down once more on its own."""
    def small(number):
        number &= 0xFFFFFFFF
        return number - (1 << 32) if number >> 31 else number
    total = 0
    for part in ["[object String]", "string", f"{day.day}raycast{day.month - 1}salt{day.year}"]:
        for letter in part:
            total = small(small(small(total) << 5) - total + ord(letter))
        total = total * -2 if total < 0 else total
    number = (total + 1) * day.day if total % 2 == 0 else (total + 3) * (day.month - 1 - day.day)
    return words[abs(number) % len(words)]


def history(port, context=None):
    session = str(uuid4())
    return session, port.request("session.open", sessionId=session, commandName="show_history", argumentValues={},
                                 preferences={}, launchContext=context or {})


def test_wordle_is_played_and_kept(data):
    today = date.today()
    word = word_of(today, LISTED)
    # A word that has no letter in common with it.
    wrong = "slate" if set(word) <= set("bcdfg") else "bbbbb"
    with web(word_lists) as (origin, seen), start("wordle", data, origin, window_launchCommand=True) as port:
        session, view = port.open("play_en-US")
        assert view["title"] == "Wordle en-US" and titles(view) == ["Guess 1 of 6", "Type a 5-letter word"] and word not in shown(view)
        assert titles(port.search(session, "abc"))[1] == "3/5 letters"
        for typed, reason in [("abc", "Not enough letters"), ("abcdef", "Too many letters"), ("zzzzz", "Not in word list"), ("жуки🎉", "Not in word list")]:
            port.search(session, typed)
            port.act(session, "guess", error="Invalid guess: " + reason)
        assert titles(port.search(session, wrong.upper()))[1] == "Valid word"
        view = port.act(session, "guess")
        assert titles(view) == ["Guess 2 of 6", "Type a 5-letter word"] and fills(panel(view, "Guess"))[:5] == [GRAY] * 5
        # The field still holds the first word; only what comes after it counts.
        assert titles(port.search(session, wrong.upper() + wrong))[1] == "Already guessed"
        assert "Find the word" in text(port.act(session, "help")) and offers(port.act(session, "back")) == ["Make Guess", "How To Play"]
        port.search(session, wrong.upper() + word)
        view = port.act(session, "guess")
        assert titles(view)[0] == "Solved in 2 of 6" and titles(view)[1].startswith("Next puzzle in ") and fills(panel(view, "Solved"))[5:10] == [GREEN] * 5
        assert offers(view) == ["Show Summary", "How To Play"] and len(seen) == 1
        assert saved(data, "games")["games"] == [{"language": "en-US", "date": today.isoformat(), "solution": word, "wordsOfGuesses": [wrong, word]}]
        time.sleep(1.1)
        assert port.refresh(session)["mode"] == "view" and port.events, "The clock stands still"
        port.act(session, "summary")
        assert sent(port, "window.launchCommand") == [{"commandName": "show_history", "launchContext": {"language": "en-US"}}]
        port.dispose(session)
    with start("wordle", data, NOWHERE) as port:
        assert titles(port.open("play_en-US")[1])[0] == "Solved in 2 of 6"
    recovers("wordle", "play_de-DE", data / "failing", word_lists, "Guess 1 of 6")


def test_wordle_can_be_lost(data):
    save(data, "games", {"games": [{"language": "de-DE", "date": date.today().isoformat(), "solution": "crane", "wordsOfGuesses": LISTED[:5]}, "odd"]})
    with web(word_lists) as (origin, _), start("wordle", data, origin) as port:
        session, view = port.open("play_de-DE")
        assert titles(view)[0] == "Guess 6 of 6"
        port.search(session, "slate")
        assert titles(port.act(session, "guess"))[0] == "The word was CRANE"
        # A game that this version cannot read is not thrown away.
        assert "odd" in saved(data, "games")["games"]


def test_wordle_history(data):
    today, earlier = date.today(), date.today() - timedelta(days=3)
    named = [day.strftime("%m/%d/%Y") for day in (today, earlier)]
    games = [{"language": "en-US", "date": earlier.isoformat(), "solution": "crane", "wordsOfGuesses": ["slate", "crane"]},
             {"language": "de-DE", "date": today.isoformat(), "solution": "slate", "wordsOfGuesses": ["crane"]}]
    save(data, "games", {"games": games})
    say = {"response": 0}
    with start("wordle", data, dialog_confirm=lambda _: dict(say), window_launchCommand=True) as port:
        session, view = history(port)
        assert titles(view) == named and beside(view, named[0]) == ["In progress"] and beside(view, named[1]) == ["Success"]
        assert "SLATE" not in shown(view), "The history gives the word of the day away"
        assert titles(port.search(session, "slate")) == [named[1]], "The search gives the word of the day away"
        view = port.search(session, "")
        press(port, session, view, "Continue Playing", named[0])
        assert sent(port, "window.launchCommand")[-1] == {"commandName": "play_de-DE", "launchContext": {}}
        press(port, session, view, "Copy Summary", named[1])
        assert copied(port) == f"Wordle • {named[1]} • 🇺🇸\n✅ • 2/6 Attempts\n\n⬜⬜🟩⬜🟩\n🟩🟩🟩🟩🟩"
        assert titles(choose(port, session, view, "en-US")) == [named[1]]
        session, view = history(port, {"language": "en-US"})
        assert titles(view) == [named[1]] and props(view)["searchBarAccessory"]["props"]["value"] == "en-US"
        view = press(port, session, view, "Delete Summary", named[1])
        assert titles(view) == [named[1]] and len(saved(data, "games")["games"]) == 2
        say["response"] = 1
        view = press(port, session, view, "Delete Summary", named[1])
        assert "No games yet" in message(view) and offers(view) == ["Start Playing (en-US)", "Start Playing (de-DE)"]
        press(port, session, view, "Start Playing (en-US)")
        assert sent(port, "window.launchCommand")[-1]["commandName"] == "play_en-US"
        session, view = history(port)
        view = press(port, session, view, "Delete All Summaries")
        assert "No games yet" in message(view) and saved(data, "games")["games"] == []


# --- nhl ---

NOW = datetime.now(timezone.utc)


def moment(days=0):
    return (NOW + timedelta(days=days)).strftime("%Y-%m-%dT%H:%M:%SZ")


def club(code, name, points=None):
    return {"abbrev": code, "name": {"default": name}, "commonName": {"default": name.split()[-1]}, **({} if points is None else {"score": points})}


def match(number, state, days, away, home, **more):
    return {"id": number, "startTimeUTC": moment(days), "gameState": state, "awayTeam": away, "homeTeam": home, "periodDescriptor": {"number": 2},
            "gameCenterLink": f"/gamecenter/{number}", **more}


GAMES = {"gamesByDate": [
    {"games": [match(11, "OFF", -2, club("STL", "St. Louis Blues", 1), club("OTT", "Ottawa Senators", 4), threeMinRecap="/video/recap-11")]},
    {"games": [match(12, "LIVE", 0, club("PIT", "Pittsburgh Penguins", 3), club("UTA", "Utah Mammoth", 2), clock={"timeRemaining": "05:12", "inIntermission": False})]},
    {"games": [match(13, "FUT", 2, club("OTT", "Ottawa Senators"), club("PIT", "Pittsburgh Penguins"), ticketsLink="https://tickets.example/13")]},
]}
LANDING = {**GAMES["gamesByDate"][1]["games"][0], "summary": {
    "scoring": [{"periodDescriptor": {"number": 1}, "goals": [
        {"teamAbbrev": {"default": "PIT"}, "timeInPeriod": "03:20", "shotType": "wrist", "strength": "pp", "firstName": {"default": "Ann"}, "lastName": {"default": "Lee"},
         "goalsToDate": 7, "awayScore": 1, "homeScore": 0, "highlightClipSharingUrl": "https://nhl.example/clip", "assists": [{"name": {"default": "B. Roe"}, "assistsToDate": 9}]}]},
        {"periodDescriptor": {"number": 2}, "goals": []}],
    "penalties": [{"periodDescriptor": {"number": 1}, "penalties": [
        {"teamAbbrev": {"default": "UTA"}, "timeInPeriod": "02:00", "duration": 2, "descKey": "high-sticking", "committedByPlayer": {"firstName": {"default": "Cy"}, "lastName": {"default": "Fox"}}, "drawnBy": {"firstName": {"default": "Ann"}, "lastName": {"default": "Lee"}}},
        {"teamAbbrev": {"default": "PIT"}, "timeInPeriod": "09:00", "duration": 2, "descKey": "too-many-men-on-the-ice"}]}],
    "threeStars": [{"playerId": 501, "name": {"default": "A. Lee"}, "teamAbbrev": "PIT", "sweaterNo": 17, "position": "C", "goals": 1, "assists": 0, "points": 1}]}}
RAIL = {"teamGameStats": [{"category": "sog", "awayValue": 25, "homeValue": 31}],
        "linescore": {"byPeriod": [{"away": 1, "home": 0}, {"away": 2, "home": 2}]}, "shotsByPeriod": [{"away": 12, "home": 15}]}


def standing(code, name, conference, division, points, **more):
    return {"teamAbbrev": {"default": code}, "teamName": {"default": name}, "teamCommonName": {"default": name.split()[-1]}, "conferenceName": conference,
            "divisionName": division, "points": points, "gamesPlayed": 30, "wins": 20, "losses": 8, "pointPctg": 0.7, "seasonId": 20262027,
            "divisionSequence": 1, "conferenceSequence": 1, "teamLogo": f"https://assets.example/{code}.svg", **more}


TEAMS = {"wildCardIndicator": True, "standings": [
    standing("UTA", "Utah Mammoth", "Western", "Central", 41, wildcardSequence=2), standing("STL", "St. Louis Blues", "Western", "Central", 44),
    standing("PIT", "Pittsburgh Penguins", "Eastern", "Metropolitan", 50)]}
SKATER = {"id": 501, "firstName": {"default": "Ann"}, "lastName": {"default": "Lee"}, "sweaterNumber": 17, "positionCode": "C", "heightInInches": 71, "weightInPounds": 206,
          "birthCity": {"default": "Oslo"}, "birthCountry": "NOR", "headshot": "https://assets.example/501.png"}
PLAYER = {**SKATER, "playerId": 501, "playerSlug": "ann-lee-501", "position": "C", "isActive": True, "birthDate": "2000-01-01", "shootsCatches": "L",
          "draftDetails": {"year": 2018, "teamAbbrev": "PIT", "round": 1, "pickInRound": 3, "overallPick": 3},
          "featuredStats": {"season": 20262027, "regularSeason": {"subSeason": {"gamesPlayed": 30, "goals": 7, "assists": 9, "points": 16, "plusMinus": -2}}},
          "last5Games": [{"gameId": 12, "gameDate": "2026-12-20", "homeRoadFlag": "R", "opponentAbbrev": "UTA", "goals": 1, "assists": 0, "points": 1, "plusMinus": 1, "pim": 0, "shifts": 20, "toi": "18:00"}],
          "seasonTotals": [{"season": 20252026, "leagueAbbrev": "NHL", "teamName": {"default": "Penguins"}, "gamesPlayed": 80}],
          "awards": [{"trophy": {"default": "Best Trophy"}, "seasons": [{"seasonId": 20242025}, {"seasonId": 20252026}]}]}


def hockey(method, host, path, query, headers, body):
    if host == "search.d3.nhle.com" and path == "/api/v1/search/player":
        return 200, [{"playerId": "501", "name": "Ann Lee", "positionCode": "C", "teamAbbrev": "PIT", "sweaterNumber": 17, "birthCity": "Oslo", "birthCountry": "NOR",
                      "heightInInches": 71, "weightInPounds": 206, "lastSeasonId": "20262027", "lastTeamAbbrev": "PIT"}]
    if host == "forge-dapi.d3.nhle.com":
        return 200, {"items": [{"fields": {"biography": "**Young**\nPlayed [well](x)."}}]}
    if host != "api-web.nhle.com":
        return 404, ""
    if found := re.fullmatch(r"/v1/club-schedule/UTA/month/(\d{4}-\d\d)", path):
        day = f"{found[1]}-05"
        return 200, {"games": [{**match(14, "OFF", 0, club("UTA", "Utah Mammoth", 5), club("STL", "St. Louis Blues", 2)), "gameDate": day, "startTimeUTC": day + "T20:00:00Z"}]}
    return {
        "/v1/scoreboard/now": (200, GAMES),
        f"/v1/standings/{datetime.now(timezone.utc):%Y-%m-%d}": (200, TEAMS),
        "/v1/gamecenter/12/landing": (200, LANDING),
        "/v1/gamecenter/12/right-rail": (200, RAIL),
        "/v1/roster/UTA/20262027": (200, {"forwards": [SKATER], "defensemen": [], "goalies": [{**SKATER, "id": 502, "firstName": {"default": "Bo"}, "positionCode": "G"}]}),
        "/v1/player/501/landing": (200, PLAYER),
    }.get(path, (404, ""))


def test_nhl_scores_and_one_game(data):
    with web(hockey) as (origin, seen), start("nhl", data, origin) as port:
        session, view = port.open("nhlScores", preferences={"team": "PIT"})
        assert titles(view, "List.Section") == ["Favorite Team", "Today's Games", "Earlier this week", "Later this week"]
        live, final, later = "Pittsburgh Penguins @ Utah Mammoth", "St. Louis Blues @ Ottawa Senators", "Ottawa Senators @ Pittsburgh Penguins"
        assert titles(view) == [live, live, final, later] and row(view, live)["subtitle"] == "2nd Period" and row(view, final)["subtitle"] == "Final"
        assert beside(view, live) == ["05:12 remaining", "PIT 3", "vs", "UTA 2"] and beside(view, later)[0].endswith("Game Start")
        press(port, session, view, "Find Tickets", later)
        press(port, session, view, "Three Min Recap", final)
        press(port, session, view, "Open in Game Center", live)
        assert opened(port) == ["https://tickets.example/13", "https://www.nhl.com/video/recap-11", "https://www.nhl.com/gamecenter/12"]
        assert titles(port.search(session, "ott blues")) == [final]
        view = press(port, session, port.search(session, ""), "Show Game", live)
        page = text(view)
        assert page.startswith("# PIT Penguins (3) @ UTA Mammoth (2)") and "2nd Period: Time Remaining: 05:12" in page
        for part in ["- PIT | **[1 - 0](https://nhl.example/clip)** | `03:20` | wrist | Ann Lee (7) PPG | A: B\\. Roe (9)", "No goals this period.",
                     "- UTA | `02:00` | Cy Fox (2:00) - high sticking against Ann Lee", "| Bench (2:00) - too many men on the ice\n",
                     "| 25 | Shots on Goal | 31 |", "| PIT Penguins | 1 | 2 | 3 |", "G: 1 A: 0 P: 1"]:
            assert part in page, (part, page)
        press(port, session, view, "View A. Lee on Game Center")
        assert opened(port)[-1] == "https://www.nhl.com/player/501"
        count = len(seen)
        press(port, session, view, "Refresh")
        assert len(seen) == count + 2
        assert titles(back(port, session, port.act(session, "old key"))) == [live, live, final, later]


def test_nhl_standings_roster_and_schedule(data):
    with web(hockey) as (origin, _), start("nhl", data, origin) as port:
        # The club from Utah has had another code when the original was made.
        session, view = port.open("nhlStandings", preferences={"team": "UHC"})
        assert titles(view, "List.Section") == ["Favorite Team", "Eastern: Metropolitan", "Western: Central"]
        assert titles(view) == ["Utah Mammoth", "Pittsburgh Penguins", "St. Louis Blues", "Utah Mammoth"]
        assert row(view, "Utah Mammoth")["subtitle"] == "52 games remaining" and beside(view, "Utah Mammoth") == ["Central: 1/2", "Western: 1/2", "41 pts", "WC: 2"]
        assert {"GP:30", "P:44", "P%:0.700"} <= set(beside(view, "St. Louis Blues"))
        press(port, session, view, "Open in Browser", "St. Louis Blues")
        assert opened(port) == ["https://www.nhl.com/blues"]
        roster = press(port, session, view, "View Roster", "Utah Mammoth")
        assert titles(roster, "List.Section") == ["Forwards", "Goalies"] and titles(roster) == ["Ann Lee", "Bo Lee"]
        assert beside(roster, "Ann Lee") == ["Oslo, NOR 🇳🇴", "5' 11\"", "206 lb"] and row(roster, "Ann Lee")["subtitle"] == "#17, C"
        view = back(port, session, roster)
        view = press(port, session, view, "View Schedule", "Utah Mammoth")
        assert len(titles(view, "Grid.Section")) == 8 and titles(view, "Grid.Item").count("05 @ STL (W)") == 8 and props(view)["columns"] == 7
        found = port.search(session, "blues january")
        assert titles(found, "Grid.Item") == ["05 @ STL (W)"] and items(found, "Grid.Item")[0]["subtitle"] == "2-5"
        assert "No such game" in items(port.search(session, "zzz"), "Grid.EmptyView")[0]["title"]


def test_nhl_players(data):
    with web(hockey) as (origin, seen), start("nhl", data, origin) as port:
        session, view = port.open("searchPlayers", arguments={"name": "ann & lee", "playerType": "true"})
        assert parse_qs(seen[0][3]) == {"culture": ["en-us"], "limit": ["100"], "q": ["ann & lee*"], "active": ["true"]}
        assert row(view, "Ann Lee")["subtitle"] == "PIT, #17, C" and "Last Played: 2027" in beside(view, "Ann Lee")
        view = press(port, session, view, "View Ann Lee")
        page = text(view)
        assert page.startswith("# Ann Lee #17, C") and "**2027 Season Stats**" in page and "| 30 | 7 | 9 | 16 | -2 |" in page
        assert "[2026\\-12\\-20 @ UTA](https://www.nhl.com/gamecenter/12)" in page and "| 25-26 NHL, Penguins | 80/" in page
        assert "## Biography\n\n**Young**\nPlayed \\[well\\]\\(x\\)\\." in page
        assert facts(view)["Awards"] == ["Best ×2"] and facts(view)["Draft"] == "2018, PIT (3 Overall), R1, P3" and "(Age: " in facts(view)["Birthdate"]
        press(port, session, view, "View Ann Lee on Game Center")
        assert opened(port) == ["https://www.nhl.com/player/ann-lee-501"] and titles(back(port, session, view)) == ["Ann Lee"]
        port.open("searchPlayers", arguments={"name": "bo", "playerType": "false"})
        assert "active" not in seen[-1][3]
        count = len(seen)
        assert "Enter the name" in message(port.open("searchPlayers", arguments={"name": " "})[1]) and len(seen) == count
    # The page of a player does not need the biography.
    with web(lambda *call: (500, "") if call[1].startswith("forge") else hockey(*call)) as (origin, _), start("nhl", data / "short", origin) as port:
        session, view = port.open("searchPlayers", arguments={"name": "ann"})
        assert "Biography" not in text(press(port, session, view, "View Ann Lee"))


def test_nhl_recovers(data):
    commands = [("nhlScores", "Ottawa Senators", {}), ("nhlStandings", "Utah Mammoth", {}), ("searchPlayers", "Ann Lee", {"arguments": {"name": "ann"}})]
    for command, expected, options in commands:
        recovers("nhl", command, data / command, hockey, expected, broken=BROKEN[:-1], **options)
    for odd in ({"odd": 1}, [], None, {"gamesByDate": [{"games": [5, {}]}], "standings": [None, {"conferenceName": 5}]}):
        with web(lambda *_: (200, odd)) as (origin, _), start("nhl", data / "odd", origin) as port:
            for command, _, options in commands:
                assert port.open(command, **options)[1]["root"]["type"] == "List"


# --- perchance-generator ---

SOURCES = {
    "pets": "title = Pets\noutput\n  {A} [animal] and <b>{import:colours}</b><br>*[size.selectOne]*\nanimal\n  owl\nsize\n  big ^2\n",
    "colours": "output\n  red\n",
    "script": "output\n  [Math.random() > 0.5 ? 'a' : 'b']",
    "no-output": "title\n  x",
    "circle": "output\n  {import:circle}{import:circle}",
    "deep": "output\n  " + "[" * 30_000 + "x" + "]" * 30_000,
    "many": "output\n  [x.selectMany(999999999).joinItems('')]\nx\n  " + "y" * 5000,
    "elsewhere": "output\n  {import:../../etc}",
    "nothing": "output\n  <script>x</script>",
    "links": "output\n  [\"[click](https://evil.example) # <img src=x>\"] !\\[\\](https://evil.example/x.png)",
    **{f"step{n}": f"output\n  {{import:step{n + 1}}}" for n in range(30)},
    "wide": "output\n  " + "".join(f"{{import:leaf{n}}}" for n in range(20)),
    **{f"leaf{n}": "output\n  x" for n in range(20)},
}


def perchance(method, host, path, query, headers, body):
    asked = parse_qs(query)
    if host != "perchance.org" or path != "/api/downloadGenerator" or asked.get("listsOnly") != ["true"]:
        return 500, ""
    name = asked["generatorName"][0]
    if name == "huge":
        return 200, b"output\n  x\n" + b"y\n" * 1_000_000
    return (200, SOURCES[name]) if name in SOURCES else (404, "")


def test_perchance_makes_a_text(data):
    with web(perchance) as (origin, seen), start("perchance-generator", data, origin) as port:
        session, view = port.open("index", preferences={"project": "https://perchance.org/Pets#edit"})
        assert view["title"] == "pets" and text(view) == "# An owl and red\n\n\\*big\\*\n" and len(seen) == 2
        assert offers(view) == ["Reload", "Paste", "Copy to Clipboard", "Open in Browser"]
        press(port, session, view, "Paste")
        press(port, session, view, "Copy to Clipboard")
        press(port, session, view, "Open in Browser")
        assert copied(port) == sent(port, "clipboard.pasteText")[0]["text"] == "An owl and red\n*big*" and opened(port) == ["https://perchance.org/pets"]
        # The lists are kept for a while; only the text is new.
        assert "owl" in text(press(port, session, view, "Reload")) and len(seen) == 2
        assert port.open("index", preferences={"project": "pets"}, arguments={"project": "colours"})[1]["title"] == "colours"
        session, view = port.open("index", preferences={"project": " "})
        assert "Enter the name of a generator" in message(view)
        press(port, session, view, "Open Extension Settings")
        assert sent(port, "settings.open")


def test_perchance_says_what_it_cannot_do(data):
    with web(perchance) as (origin, _), start("perchance-generator", data, origin) as port:
        for name, reason in [("script", "needs JavaScript"), ("no-output", '"output"'), ("circle", "nested too deeply"), ("deep", ""), ("many", ""),
                             ("elsewhere", "odd name"), ("nothing", "no text"), ("step0", "nested too deeply"), ("wide", "too many other generators"), ("huge", "too large"),
                             ("unknown", "no generator with the name")]:
            begun = time.monotonic()
            _, view = port.open("index", arguments={"project": name})
            assert reason in message(view) and offers(view) == ["Reload", "Open in Browser"], (name, view)
            assert time.monotonic() - begun < 20, name
        assert "Enter the name" in message(port.open("index", arguments={"project": "../../x"})[1])
        page = text(port.open("index", arguments={"project": "links"})[1])
        assert "\\[click\\]\\(https://evil\\.example\\)" in page and not re.search(r"(?<!\\)[\[<]", page), page
    failure = ["HTTP 500", "rate limiting", "no generator", "HTTP 403", "output", "output"]
    for answer, reason in zip(BROKEN, failure):
        recovers("perchance-generator", "index", data / f"failing-{reason}", perchance, "An owl", broken=[answer], again="Reload", failure=reason, arguments={"project": "pets"})


# --- twitch-chat ---

class Twitch:
    """A small chat server: IRC over a WebSocket. `greet` lines are sent to everybody who joins."""

    def __init__(self):
        self.heard, self.links, self.gone = [], [], 0
        self.status, self.proof, self.greet = None, True, [":tmi ROOMSTATE #some_one"]

    @contextmanager
    def running(self):
        twitch = self

        class Handler(socketserver.StreamRequestHandler):
            def handle(self):
                try:
                    twitch.serve(self)
                except (OSError, EOFError):
                    pass

        class Server(socketserver.ThreadingTCPServer):
            daemon_threads, allow_reuse_address = True, True
        with Server(("127.0.0.1", 0), Handler) as server:
            Thread(target=server.serve_forever, daemon=True).start()
            self.env = {"TEZBAR_PORT_TWITCH": f"127.0.0.1:{server.server_address[1]}"}
            try:
                yield self
            finally:
                server.shutdown()

    def serve(self, link):
        link.rfile.readline()
        headers = {}
        while line := link.rfile.readline().decode().strip():
            name, value = line.split(":", 1)
            headers[name.lower()] = value.strip()
        if self.status:
            link.wfile.write(f"HTTP/1.1 {self.status} No\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".encode())
            return
        proof = base64.b64encode(hashlib.sha1((headers["sec-websocket-key"] + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()).digest()).decode()
        link.wfile.write(f"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {proof if self.proof else 'x'}\r\n\r\n".encode())
        try:
            while (line := self.read(link)) is not None:
                self.heard.append(line)
                if line.startswith("JOIN"):
                    self.links.append(link)
                    self.say(*self.greet)
        finally:
            self.gone += 1

    def raw(self, body, kind=0x81):
        size = bytes([len(body)]) if len(body) < 126 else b"\x7e" + struct.pack(">H", len(body)) if len(body) < 65536 else b"\x7f" + struct.pack(">Q", len(body))
        self.links[-1].wfile.write(bytes([kind]) + size + body)

    def say(self, *lines):
        if lines:
            self.raw("".join(line + "\r\n" for line in lines).encode())

    @staticmethod
    def read(link):
        def take(count):
            data = link.rfile.read(count)
            if len(data) < count:
                raise EOFError
            return data
        while True:
            kind, size = take(2)
            assert size & 0x80 and size & 0x7F < 126, "a client has to mask its frames, and ours are short"
            mask, body = take(4), take(size & 0x7F)
            body = bytes(b ^ mask[i % 4] for i, b in enumerate(body))
            if kind & 0x0F == 8:
                return None
            if kind & 0x0F == 1:
                return body.decode().strip()


CHAT = "Open Chat in Browser"
STREAM = {"streamName": "https://www.twitch.tv/Some_One"}


def comes(port, session, done, seconds=20):
    """Draws the list, as the app does when the extension asks for it, until `done` accepts its rows."""
    end, view = time.monotonic() + seconds, None
    while time.monotonic() < end:
        view = port.refresh(session)
        if view["mode"] == "view" and done(titles(view)):
            return view
        time.sleep(0.05)
    raise AssertionError(f"This did not come: {view}")


def happens(done, seconds=20):
    end = time.monotonic() + seconds
    while not done():
        assert time.monotonic() < end, "This did not happen"
        time.sleep(0.02)


def test_twitch_chat_is_read_and_left(data):
    with Twitch().running() as twitch, start("twitch-chat", data, env=twitch.env, navigation_popToRoot=ACCEPTED) as port:
        session, view = port.open("index", preferences=STREAM)
        assert view["title"] == "some_one's Chat" and titles(view)[0] == CHAT
        comes(port, session, lambda rows: rows == [CHAT, "Waiting for messages…"])
        assert twitch.heard[0] == "CAP REQ :twitch.tv/tags twitch.tv/commands" and re.fullmatch(r"NICK justinfan\d{5}", twitch.heard[1]) and twitch.heard[2] == "JOIN #some_one"
        twitch.say("@color=#FF7F50;mod=0 :ada!ada@x PRIVMSG #some_one :hello: Жук 🎉", "PING :tmi.twitch.tv")
        view = comes(port, session, lambda rows: rows == [CHAT, "ada"])
        assert row(view, "ada")["subtitle"] == "hello: Жук 🎉" and row(view, "ada")["icon"]["tintColor"] == "#FF7F50" and row(view, "ada")["actionIds"] == []
        happens(lambda: "PONG :tmi.twitch.tv" in twitch.heard)
        # The app is asked to draw the list again, but at most twice a second.
        happens(lambda: port.refresh(session) and port.events)
        twitch.say(":bob!bob@x PRIVMSG #some_one :hi")
        comes(port, session, lambda rows: rows == [CHAT, "bob", "ada"])
        assert titles(port.search(session, "AD")) == [CHAT, "ada"]
        port.act(session, "open-chat")
        assert opened(port) == ["https://www.twitch.tv/popout/some_one/chat"] and sent(port, "navigation.popToRoot")
        port.dispose(session)
        # Nothing goes on after the command.
        happens(lambda: twitch.gone == 1)


def test_twitch_chat_comes_back_after_a_failure(data):
    twitch = Twitch()
    twitch.status = 503
    with twitch.running(), start("twitch-chat", data, env=twitch.env) as port:
        session, _ = port.open("index", preferences=STREAM)
        view = comes(port, session, lambda rows: "Twitch refused the connection (HTTP 503)." in rows)
        assert offers(view, titles(view)[1]) == ["Try Again", CHAT]
        twitch.status, twitch.proof = None, False
        port.act(session, "retry")
        comes(port, session, lambda rows: "Twitch refused the connection (HTTP 101)." in rows)
        twitch.proof = True
        port.act(session, "retry")
        comes(port, session, lambda rows: rows[1] == "Waiting for messages…")
        twitch.say(":ada!ada@x PRIVMSG #some_one :one")
        comes(port, session, lambda rows: "ada" in rows)
        for ending in (lambda: twitch.raw(b"", 0x88), lambda: twitch.say(":tmi RECONNECT")):
            joined = len(twitch.links)
            ending()
            happens(lambda: len(twitch.links) > joined)
            # What was said before the break is still there.
            comes(port, session, lambda rows: rows == [CHAT, "ada"])
        twitch.say(":tmi NOTICE #some_one :This channel is suspended.")
        comes(port, session, lambda rows: rows[1] == "This channel is suspended.")


def test_twitch_chat_withstands_strangers(data):
    with Twitch().running() as twitch, start("twitch-chat", data, env=twitch.env) as port:
        session, _ = port.open("index", preferences=STREAM)
        comes(port, session, lambda rows: rows[1] == "Waiting for messages…")
        for _ in range(20):
            twitch.say(*[f":user{n}!u@x PRIVMSG #some_one :message {n}" for n in range(300)])
        twitch.say("", ":", "@", "@;;; :", ":x PRIVMSG", ":me!m@x PRIVMSG #some_one :\x01ACTION waves\x01", ":y!y@x PRIVMSG #some_one :\u202e\u200b",
                   ":z!z@x PRIVMSG #some_one :a\u202eb\x07 [x](javascript:1)" + "я" * 9000, "@color=url(x) :last!l@x PRIVMSG #some_one :end")
        view = comes(port, session, lambda rows: rows[1] == "last")
        assert len(titles(view)) == 101 and titles(view)[2] == "z" and row(view, "z")["subtitle"].startswith("ab [x](javascript:1)я") and len(row(view, "z")["subtitle"]) <= 1000
        assert isinstance(row(view, "last")["icon"], str) and "me" not in titles(view)
        # Too large, not text, or no frame at all: the connection ends and a new one starts.
        for odd in (b"\x81\x7f" + struct.pack(">Q", 1 << 40), b"\x81\x02\xff\xfe", b"\xff" * 20):
            joined = len(twitch.links)
            twitch.links[-1].wfile.write(odd)
            happens(lambda: len(twitch.links) > joined)
        twitch.say(":ada!ada@x PRIVMSG #some_one :still here")
        comes(port, session, lambda rows: rows[1] == "ada")


def test_twitch_chat_needs_a_channel(data):
    with Twitch().running() as twitch, start("twitch-chat", data, env=twitch.env) as port:
        for name in ("", "a b", "x\r\nJOIN #y", "../x"):
            session, view = port.open("index", preferences={"streamName": name})
            assert "No Channel" in message(view)
        press(port, session, view, "Open Extension Settings")
        assert sent(port, "settings.open") and not twitch.heard


if __name__ == "__main__":
    run(globals())
