"""Protocol tests for the data-04 lane. Run through tools/remote.py.

Every request goes to a local server, every copy, paste, link and question to this file, and DevPod
is a small script in a temporary folder. Nothing here can reach an account, a storage or a program
of the computer.
"""
import base64
from contextlib import contextmanager
from datetime import datetime, timedelta, timezone
import hashlib
import hmac
import json
import os
from pathlib import Path
import re
import sys
from typing import NamedTuple
from urllib.parse import parse_qs, parse_qsl, unquote, urlsplit
import zlib

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import FakeTools, Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
WINDOWS = os.name == "nt"


# --- helpers ----------------------------------------------------------------------------------

class Call(NamedTuple):
    key: str
    query: dict
    sent: object
    headers: dict


class Site:
    """Canned answers by "METHOD host/path". An answer is JSON data, a finished (status, body), or
    a function of (query, body, headers) that returns one of these."""

    def __init__(self, table):
        self.table, self.down, self.calls = table, None, []

    def __call__(self, method, host, path, query, headers, body):
        key = f"{method} {host}{unquote(path)}"
        query = dict(parse_qsl(query, keep_blank_values=True))
        headers = {name.lower(): value for name, value in headers.items()}
        sent = json.loads(body) if body else None
        self.calls.append(Call(key, query, sent, headers))
        if self.down:
            return self.down
        answer = self.table.get(key)
        if callable(answer):
            answer = answer(query, sent, headers)
        if answer is None:
            return 404, {"message": f"no {key}"}
        return answer if isinstance(answer, tuple) else (200, answer)

    def sent(self, part):
        return [call for call in self.calls if part in call.key]


@contextmanager
def drive(data, slug, site=None, secrets=(), effects=None, env=None):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret may
    be in a view, a host call or a readable file."""
    say = {"response": 1}
    host = {"host.shell.open": True, "host.clipboard.write": True, "host.settings.open": True, "host.window.visibility": True,
            "host.dialog.confirm": lambda _: dict(say), **(effects or {})}
    with web(site or Site({})) as (origin, _), Port(BINS, LANE, slug, data, host, origin, env) as port:
        inner, current = port.request, {}
        port.say, port.replies, port.current = say, [], current

        def request(method, **params):
            session, pressed = params.get("sessionId"), (params.get("payload") or {}).get("actionId")
            # The extension ignores buttons of a view that was replaced, so a test must not press them.
            assert not pressed or f'"{pressed}"' in current[session], "this view was already replaced"
            reply = inner(method, **params)
            port.replies.append(reply)
            if isinstance(reply, dict) and reply.get("root"):
                current[session] = json.dumps(reply)
            return reply
        port.request = request
        yield port
        shown = json.dumps([port.replies, port.calls], ensure_ascii=False)
        for secret in secrets:
            assert secret not in shown, f"{secret} was shown"
    for file in data.rglob("*"):
        if file.is_file():
            raw = file.read_bytes()
            for secret in secrets:
                assert secret.encode() not in raw, f"{secret} is readable in {file.name}"


def item(view, title):
    found = [i for i in items(view) if i["title"] == title]
    assert found, f"No row {title!r} in {titles(view)}"
    return found[0]


def press(port, session, view, title, row=None, /, error=None, **values):
    return port.act(session, action(view, title, row and item(view, row)), error=error, **values)


def offers(view, row):
    """The actions of a row in their order; the first is the one Enter runs."""
    known = {a["id"]: a["title"] for a in view["actions"]}
    return [known[key] for key in item(view, row)["actionIds"]]


def call(port, session, action_id, **values):
    """A callback of a field, a menu or the back button. Those are not in the list of actions."""
    return port.request("session.call", sessionId=session, operation="extension:invoke-action",
                        payload={"actionId": action_id, "formValues": values})


def back(port, session, view):
    return call(port, session, view["root"]["props"]["backActionId"])


def choose(port, session, view, value):
    """Uses the menu beside the search field."""
    menu = next(n["props"] for n in nodes(view["root"]) if n["type"] == "List.Dropdown")
    options = [n["props"]["value"] for n in nodes(view["root"]) if n["type"] == "List.Dropdown.Item"]
    assert value in options, (value, options)
    return call(port, session, menu["actionId"], value=value)


def change(port, session, view, field, value):
    """Changes a form field that answers at once."""
    return call(port, session, fields(view)[field]["actionId"], value=value)


def notice(reply):
    return " ".join(effect.get("title") or "" for effect in reply.get("effects") or [])


def extras(view, row):
    return [extra["text"] if "text" in extra else extra["tag"]["value"] for extra in item(view, row).get("accessories") or []]


def around(view, row):
    if not row:
        return view["root"]
    return next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == row)


def facts(view, row=None):
    """Metadata labels of a Detail, or of the side panel of the row called `row`."""
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(around(view, row)) if n["type"].endswith("Metadata.Label")}


def tags(view):
    return {n["props"]["title"]: [c["props"]["text"] for c in n["children"]] for n in nodes(view["root"]) if n["type"].endswith("Metadata.TagList")}


def sections(view):
    return titles(view, "List.Section")


def says(view):
    """The text of an empty list or of a Detail."""
    root = view["root"]
    if root["type"] == "Detail":
        return root["props"]["markdown"].replace("\\", "")
    return " ".join(f"{e['title']} {e['description']}" for e in items(view, "List.EmptyView"))


def fields(view):
    assert view["root"]["type"] == "Form", view["root"]["type"]
    return {n["props"]["id"]: n["props"] for n in nodes(view["root"]) if n["props"].get("id")}


def lines(view):
    """The descriptions in a form."""
    return " ".join(n["props"]["text"] for n in nodes(view["root"]) if n["type"] == "Form.Description")


def hosted(port, name):
    return [params for method, params in port.calls if method == name]


def asked(port):
    return hosted(port, "host.dialog.confirm")


def opened(port):
    return [params["target"] if "target" in params else params["url"] for params in hosted(port, "host.shell.open")]


def copied(port):
    return hosted(port, "host.clipboard.write")[-1]["text"]


def setup(port, command, words, button=None, **options):
    """A command without its key says so, and leads to the settings and to the page for a key."""
    session, view = port.open(command, **options)
    assert words in says(view), says(view)
    press(port, session, view, "Open Settings")
    assert port.calls[-1] == ("host.settings.open", {"section": "extensions"})
    if button:
        press(port, session, view, button)
        assert opened(port)[-1].startswith("https://")


def fails_then_recovers(port, site, command, **options):
    """Opens a command while the service is broken in several ways, then again when it works."""
    session = view = None
    for down, words in [((503, "<h1>down</h1>"), "HTTP 503"), ((200, "no json"), "not valid JSON"), ((429, {}, {"Retry-After": "60"}), "limits")]:
        site.down = down
        if session is None:
            session, view = port.open(command, **options)
        else:
            view = press(port, session, view, "Refresh")
        assert words in says(view) and not titles(view), (words, says(view))
        assert "<h1>" not in json.dumps(view)
    site.down = None
    return session, press(port, session, view, "Refresh")


def sha(data):
    return hashlib.sha256(data).hexdigest()


# --- Japanese Lorem Ipsum Generator -----------------------------------------------------------

def test_lipsum(data):
    with drive(data, "lipsum") as port:
        _, reply = port.open("generate-dummy-text", arguments={"numberOfChars": "120", "language": "en"})
        assert reply["mode"] == "no-view" and "Copied" in reply["message"], reply
        assert len(copied(port)) == 120 and re.fullmatch(r"[ -~]+", copied(port))
        port.open("generate-dummy-text", arguments={"numberOfChars": "80"})
        assert len(copied(port)) == 80 and copied(port)[-1] in "。！？" and not re.search("[a-z]", copied(port))
        port.open("generate-dummy-text", arguments={"numberOfChars": "99999", "language": ""}, preferences={"defaultLanguage": "en"})
        assert len(copied(port)) == 10_000 and copied(port).isascii()
        port.open("generate-dummy-text")
        assert len(copied(port)) == 1 and len(port.calls) == 4


# --- Tiktoken ---------------------------------------------------------------------------------

VOCABULARIES = {file.stem: file.read_bytes() for file in (LANE / "tests" / "tiktoken").glob("*.tiktoken")}
SOURCE = "openaipublic.blob.core.windows.net/encodings"


def tiktoken(data, site=None):
    """The small vocabularies of the tests stand in for the published ones, so their sums do too."""
    site = site or Site({f"GET {SOURCE}/{name}.tiktoken": (200, raw) for name, raw in VOCABULARIES.items()})
    site.selected = {"text": ""}
    env = {f"TEZBAR_W17_SHA_{name}": sha(raw) for name, raw in VOCABULARIES.items()}

    def selection(params):
        assert params["kind"] == "text"
        return Exception("nothing is selected") if site.selected["text"] is None else dict(site.selected)
    return site, drive(data, "tiktoken", site, effects={"host.selection.read": selection}, env=env)


def test_tiktoken_vectors(data):
    """The numbers of the original library, forth and back."""
    vectors = json.loads((LANE / "tests" / "tiktoken" / "vectors.json").read_text(encoding="utf-8"))
    site, running = tiktoken(data)
    with running as port:
        for encoding, lists in vectors["tokens"].items():
            for text, tokens in zip(vectors["texts"], lists, strict=True):
                site.selected["text"] = text
                session, view = port.open("encode", preferences={"encoding": encoding})
                about = facts(view)
                assert (about["Tokens"], about["Text Length"], about["Encoding"]) == (str(len(tokens)), str(len(text.encode("utf-16-le")) // 2), encoding), about
                assert "Copied" in notice(press(port, session, view, "Copy Result"))
                assert json.loads(copied(port)) == tokens, (encoding, text)
                site.selected["text"] = json.dumps(tokens)
                session, view = port.open("decode", preferences={"encoding": encoding})
                assert facts(view)["Tokens"] == str(len(tokens))
                press(port, session, view, "Copy Result")
                assert copied(port) == text
        # Six encodings share four files, and each file was loaded once.
        assert len(site.calls) == 4 and not any(call.query for call in site.calls)


def test_tiktoken_problems(data):
    good = VOCABULARIES["o200k_base"]
    site, running = tiktoken(data)
    with running as port:
        session, view = port.open("encode")
        assert "No Selected Text" in says(view) and not site.calls
        site.selected["text"] = None
        assert "No Selected Text" in says(press(port, session, view, "Refresh"))
        assert [params["visible"] for params in hosted(port, "host.window.visibility")] == [False, True] * 2
        site.selected["text"] = "Hello world"
        site.down = (503, "<h1>")
        session, view = port.open("encode")
        assert "Vocabulary Not Loaded" in says(view) and "HTTP 503" in says(view) and "<h1>" not in says(view)
        site.down = (200, good[:-20])
        view = press(port, session, view, "Refresh")
        assert "Unexpected Vocabulary" in says(view) and not list(data.rglob("*.tiktoken"))
        site.down, before = None, len(hosted(port, "host.selection.read"))
        view = press(port, session, view, "Refresh")
        assert "[13225,2375]" in says(view) and len(hosted(port, "host.selection.read")) == before
        saved = data / "vocabularies" / "o200k_base.tiktoken"
        assert saved.read_bytes() == good
        saved.write_bytes(b"damaged")
        site.selected["text"] = "x" * 1000 + " ``` <b>"
        view = press(port, session, view, "Refresh")
        assert "(Beginning)" in says(view) and saved.read_bytes() == good
        for text, command, words in [("a <|endoftext|> b", "encode", "Not Encoded"), ("[13225, 4000000000]", "decode", "Not Decoded"),
                                     ("Привет", "decode", "No Token Numbers"), ("x" * 2_100_000, "encode", "Text Too Long")]:
            site.selected["text"] = text
            assert words in says(port.open(command)[1]), words


# --- Wrap Unwrap ------------------------------------------------------------------------------

def test_wrap_and_unwrap(data):
    vectors = json.loads((LANE / "tests" / "wrap" / "vectors.json").read_text(encoding="utf-8"))
    desk = {"selection": "", "clipboard": ""}
    effects = {"host.selection.read": lambda _: {"text": desk["selection"]}, "host.clipboard.read": lambda _: {"text": desk["clipboard"]}, "host.clipboard.pasteText": True}
    with drive(data, "wrap-unwrap", effects=effects) as port:
        pasted = lambda: hosted(port, "host.clipboard.pasteText")[-1]["text"]  # noqa: E731
        # The empty text is for the unit test; the command asks for a text then, see below.
        cases = [case for case in vectors["cases"] if case["text"]]
        assert len(cases) > 10
        for case in cases:
            desk["selection"] = case["text"]
            for width, wanted in zip(vectors["widths"], case["wrap"], strict=True):
                port.open("wrap-text", preferences={"width": str(width)})
                assert pasted() == wanted
            for (hyphens, blank, flat), wanted in zip(vectors["options"], case["unwrap"], strict=True):
                port.open("unwrap-text", preferences={"hyphenation": hyphens, "keepBlankLines": blank, "flattenBullets": flat})
                assert pasted() == wanted
        assert not hosted(port, "host.clipboard.write") and not hosted(port, "host.clipboard.read")

        desk.update(selection="", clipboard="one\ntwo")
        _, reply = port.open("unwrap-text")
        assert pasted() == "one two" and reply["message"] == "Pasted unwrapped text"
        desk.update(selection="a b", clipboard="twelve signs and more words")
        _, reply = port.open("wrap-text", preferences={"source": "clipboard", "action": "copy", "width": "1"})
        # Like the original, never narrower than 20 columns.
        assert copied(port) == "twelve signs and\nmore words" and reply["message"] == "Copied wrapped text"
        _, reply = port.open("wrap-text", preferences={"hideHUD": True})
        assert pasted() == "a b" and not reply.get("message") and not notice(reply)
        # Tezbar was out of the way every time, and comes back only when something is wrong.
        assert all(params["visible"] is False for params in hosted(port, "host.window.visibility"))
        desk.update(selection="", clipboard="")
        for command in ["wrap-text", "unwrap-text"]:
            port.open(command, error="No text available")
        assert port.calls[-1] == ("host.window.visibility", {"visible": True})


# --- PrivateBin -------------------------------------------------------------------------------

def aes(key):
    """AES-256 for one block, written from the standard to check the port with other code."""
    double = lambda b: (b << 1 ^ (27 if b & 128 else 0)) & 255  # noqa: E731
    box, p, q = [99] * 256, 1, 1
    while True:
        p ^= double(p)
        for shift in (1, 2, 4):
            q = (q ^ q << shift) & 255
        q ^= 9 if q & 128 else 0
        x = q
        for turn in range(1, 5):
            x ^= (q << turn | q >> 8 - turn) & 255
        box[p] = x ^ 99
        if p == 1:
            break
    words, constant = [list(key[i:i + 4]) for i in range(0, 32, 4)], 1
    for i in range(8, 60):
        word = words[-1]
        if i % 8 == 0:
            word = [box[b] for b in word[1:] + word[:1]]
            word[0] ^= constant
            constant *= 2
        elif i % 8 == 4:
            word = [box[b] for b in word]
        words.append([a ^ b for a, b in zip(words[i - 8], word)])
    keys = [sum(words[i:i + 4], []) for i in range(0, 60, 4)]

    def block(data):
        state = [a ^ b for a, b in zip(data, keys[0])]
        for turn in range(1, 15):
            state = [box[state[(i + 4 * (i % 4)) % 16]] for i in range(16)]
            if turn < 14:
                columns = [state[i:i + 4] for i in range(0, 16, 4)]
                state = [double(c[i]) ^ double(c[(i + 1) % 4]) ^ c[(i + 1) % 4] ^ c[(i + 2) % 4] ^ c[(i + 3) % 4] for c in columns for i in range(4)]
            state = [a ^ b for a, b in zip(state, keys[turn])]
        return bytes(state)
    return block


def gcm_open(key, iv, sealed, about):
    """AES-GCM with an IV of any length. Fails when anything was changed."""
    block = aes(key)
    number = lambda raw: int.from_bytes(raw, "big")  # noqa: E731
    factor = number(block(bytes(16)))

    def times(x, y):
        product = 0
        for bit in range(127, -1, -1):
            if y >> bit & 1:
                product ^= x
            x = x >> 1 ^ (0xe1 << 120 if x & 1 else 0)
        return product

    def digest(*parts):
        value = 0
        for part in parts:
            for i in range(0, len(part), 16):
                value = times(value ^ number(part[i:i + 16].ljust(16, b"\0")), factor)
        return value
    text, mark = sealed[:-16], sealed[-16:]
    start = digest(iv, (8 * len(iv)).to_bytes(16, "big"))
    lengths = (8 * len(about) << 64 | 8 * len(text)).to_bytes(16, "big")
    assert number(mark) == digest(about, text, lengths) ^ number(block(start.to_bytes(16, "big"))), "the paste was changed"
    out = b""
    for i in range(0, len(text), 16):
        counter = start >> 32 << 32 | (start + 1 + i // 16) & 0xffffffff
        out += bytes(a ^ b for a, b in zip(text[i:i + 16], block(counter.to_bytes(16, "big"))))
    return out


def unbase58(text):
    number = 0
    for sign in text:
        number = 58 * number + "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz".index(sign)
    return number.to_bytes(32, "big")


def reads(body, key, password=""):
    """What a reader of the link gets, by the documented format."""
    (iv, salt, rounds, *_), *_ = body["adata"]
    about = json.dumps(body["adata"], separators=(",", ":")).encode()
    derived = hashlib.pbkdf2_hmac("sha256", key + password.encode(), base64.b64decode(salt), rounds, 32)
    return json.loads(zlib.decompress(gcm_open(derived, base64.b64decode(iv), base64.b64decode(body["ct"]), about), -15))


def paste(**values):
    return {"pasteData": "Привет 😀", "password": "", "expire": "1day", "format": "plaintext", "burnAfterRead": False, "attachment": [], **values}


BIN = {"url": "https://bin.example.com/team/"}


def test_privatebin(data):
    for case in json.loads((LANE / "tests" / "privatebin" / "vectors.json").read_text(encoding="utf-8"))["cases"]:
        body = {"adata": json.loads(case["aad"]), "ct": case["ct"]}
        assert unbase58(case["base58"]) == base64.b64decode(case["key"])
        assert reads(body, base64.b64decode(case["key"]), case["password"]) == json.loads(case["data"]), "the check itself is wrong"
    site = Site({"POST bin.example.com/team/": {"status": 0, "id": "f468483c313401e8", "deletetoken": "del-token"}})
    file = data / "Отчёт.md"
    file.write_text("# hi", encoding="utf-8")
    with drive(data, "privatebin", site) as port:
        keys = set()
        for include in [True, False]:
            session, view = port.open("create", preferences={**BIN, "includePassword": include})
            assert list(fields(view)) == ["pasteData", "password", "expire", "format", "burnAfterRead", "attachment"]
            view = press(port, session, view, "Create Paste and Copy Link", **paste(password="s3cret-word", format="markdown", burnAfterRead=True, attachment=[str(file)]))
            link, _, rest = copied(port).partition("\n")
            assert rest == ("Password: s3cret-word" if include else "")
            address, _, key = link.partition("#")
            assert address == "https://bin.example.com/team/?f468483c313401e8"
            sent = site.calls[-1]
            assert sent.headers["x-requested-with"] == "JSONHttpRequest" and sent.sent["v"] == 2 and sent.sent["meta"] == {"expire": "1day"}
            assert sent.sent["adata"][0][2:] == [100000, 256, 128, "aes", "gcm", "zlib"] and sent.sent["adata"][1:] == ["markdown", 0, 1]
            got = reads(sent.sent, unbase58(key), "s3cret-word")
            assert got == {"paste": "Привет 😀", "attachment": "data:text/markdown;base64,IyBoaQ==", "attachment_name": "Отчёт.md"}
            # Neither the key nor the password is on the screen or on its way to the server.
            for secret in [key, "s3cret-word"]:
                assert secret not in json.dumps([port.replies, site.calls]), secret
            assert "Paste Created" in says(view) and facts(view)["Expires"] == "1 day"
            press(port, session, view, "Copy Link")
            assert copied(port).startswith(link)
            keys.add(key)
        assert len(keys) == 2
        view = press(port, session, view, "Create Another Paste")
        assert fields(view)["pasteData"]["defaultValue"] == ""


def test_privatebin_form(data):
    site = Site({"POST bin.example.com/team/": (200, {"status": 1, "message": "Please wait 10 seconds <b>"})})
    with drive(data, "privatebin", site) as port:
        setup(port, "create", "PrivateBin Address Missing", preferences={"url": ""})
        setup(port, "create", "http://", preferences={"url": "http://bin.example.com"})
        session, view = port.open("create", preferences={**BIN, "includePassword": False})
        view = change(port, session, view, "pasteData", "# Title")
        assert fields(view)["format"]["value"] == "markdown" and "Markdown detected" in notice(view)
        view = change(port, session, view, "format", "syntaxhighlighting")
        assert fields(view)["format"]["value"] == "syntaxhighlighting"
        view = press(port, session, view, "Generate and Copy Password")
        password = fields(view)["password"]["value"]
        assert len(password) == 8 and copied(port) == password
        view = press(port, session, view, "Create Paste and Copy Link", error="Enter the text", **paste(pasteData="", password="hush-hush"))
        assert fields(view)["pasteData"]["error"] and "hush-hush" not in json.dumps(port.replies) and not site.calls
        view = press(port, session, view, "Create Paste and Copy Link", error="Please wait 10 seconds", **paste())
        for down, words in [((413, "<h1>"), "more than the server accepts"), ((302, "", {"Location": "https://other.example.com/"}), "another address"),
                            ((500, "<h1>"), "HTTP 500"), ((200, "<h1>hello</h1>"), "PrivateBin server"), ((200, {"status": 0, "id": "../x"}), "PrivateBin server")]:
            site.down = down
            view = press(port, session, view, "Create Paste and Copy Link", error=words, **paste())
        large = data / "large.bin"
        with large.open("wb") as file:
            file.truncate(20 * 1024 * 1024 + 1)
        count = len(site.calls)
        for path, words in [(large, "larger than 20 MB"), (data, "not a folder"), (data / "gone", "no longer be read")]:
            view = press(port, session, view, "Create Paste and Copy Link", error=words, **paste(attachment=[str(path)]))
        assert len(site.calls) == count and len(hosted(port, "host.clipboard.write")) == 1
        site.down = (200, {"status": 0, "id": "abc"})
        assert "Paste Created" in says(press(port, session, view, "Create Paste and Copy Link", **paste()))
        large.unlink()


# --- Ultrahuman -------------------------------------------------------------------------------

RING = "partner.ultrahuman.com/api/v1/partner/daily_metrics"


def day(ago=0):
    return (datetime.now() - timedelta(days=ago)).strftime("%Y-%m-%d")


def measurements(query, _, headers):
    if headers.get("authorization") != "ring-secret-1":
        return 401, {"error": "bad key"}
    if "email" in query and query["email"] != "ann@example.com":
        return 404, {"error": "no"}
    entries = [
        {"type": "recovery_index", "object": {"value": 84 if query["date"] == day() else 41}},
        {"type": "movement_index", "object": {"value": 62}},
        {"type": "hr", "object": {"last_reading": 58, "values": [{"value": 58, "timestamp": int(datetime.now(timezone.utc).timestamp()) - 600}]}},
        {"type": "steps", "object": {"total": 10432}},
        {"type": "sleep", "object": {"score": 77, "details": {"summary": [{"title": "Sleep Efficiency", "score": 91, "state": "optimal", "state_title": "Optimal"}],
                                                             "sleep_stages": [{"title": "Deep Sleep", "type": "deep_sleep", "percentage": 20, "stage_time_text": "1h 30m"}],
                                                             "quick_metrics": [{"type": "time_in_bed", "display_text": "8h 2m"}]}}},
    ]
    return {"data": {"metrics": {query["date"]: entries}}, "error": None, "status": 200}


def test_ultrahuman(data):
    site = Site({f"GET {RING}": measurements})
    key = {"apiKey": "ring-secret-1"}
    with drive(data, "ultrahuman", site, ["ring-secret-1", "wrong-secret"]) as port:
        setup(port, "ultrahuman-summary", "API Key Missing", "Get an API Key")
        assert not site.calls
        session, view = fails_then_recovers(port, site, "ultrahuman-summary", preferences=key)
        assert titles(view) == ["Recovery", "Sleep", "Movement", "Heart Rate", "Steps"] and site.calls[-1].query == {"date": day()}
        assert (item(view, "Recovery")["subtitle"], extras(view, "Recovery")) == ("84", ["Optimal"])
        assert (item(view, "Heart Rate")["subtitle"], extras(view, "Heart Rate")) == ("58 BPM", ["10m ago"])
        press(port, session, view, "Copy Value", "Steps")
        assert copied(port) == "10,432 steps"
        assert titles(port.search(session, "heart")) == ["Heart Rate"]
        _, view = port.open("ultrahuman-summary-yesterday", preferences={**key, "email": " ann@example.com "})
        assert site.calls[-1].query == {"date": day(1), "email": "ann@example.com"} and extras(view, "Recovery") == ["Needs Attention"]
        _, view = port.open("ultrahuman-sleep", preferences=key)
        assert sections(view) == ["Sleep Score", "Sleep Metrics", "Sleep Stages", "Sleep Duration"]
        assert [item(view, row)["subtitle"] for row in ["Sleep Score", "Sleep Efficiency", "Deep Sleep", "Time in Bed", "SpO2"]] == ["77", "91", "1h 30m", "8h 2m", "No data"]
        assert "No Shared Data" in says(port.open("ultrahuman-summary", preferences={**key, "email": "bob@example.com"})[1])
        assert "Unauthorized" in says(port.open("ultrahuman-sleep", preferences={"apiKey": "wrong-secret"})[1])
        site.down = (200, {"data": {"metrics": {}}})
        session, view = port.open("ultrahuman-summary", preferences=key)
        assert "No Data Yet" in says(view)
        site.down = None
        assert len(titles(press(port, session, view, "Refresh"))) == 5


# --- Laravel Shift ----------------------------------------------------------------------------

def test_laravel_shift(data):
    here = '"${PWD}:/project:delegated"' if WINDOWS else '"${PWD}":/project:delegated'
    with drive(data, "laravel-shift") as port:
        setup(port, "generate-shift", "Docker Token Missing", "Open Laravel Shift")
        settings = {"dockerToken": "dock er's-t0ken", "gitAuthorName": "Ann O'Hara; ls", "gitAuthorEmail": "ann@example.com"}
        session, view = port.open("generate-shift", preferences=settings)
        shown = lambda: fields(view)["shiftCommand"]["value"]  # noqa: E731
        name = "'GIT_AUTHOR=Ann O''Hara; ls'" if WINDOWS else "'GIT_AUTHOR=Ann O'\\''Hara; ls'"
        rest = f"-e SHIFT_TOKEN=•••••••• -e {name} -e 'GIT_EMAIL=ann@example.com' shift"
        assert shown() == f"docker run -v {here} -e SHIFT_CODE=11 {rest}"
        assert "contains your Docker token" in lines(view)
        view = change(port, session, view, "shiftCode", "PU10")
        view = change(port, session, view, "projectPath", "/srv/my app$(x)")
        assert shown() == f"docker run -v '/srv/my app$(x):/project:delegated' -e SHIFT_CODE=PU10 {rest}"
        view = change(port, session, view, "shiftCode", "11; rm")
        assert "SHIFT_CODE=PU10 " in shown()
        edited = shown() + " --verbose"
        view = press(port, session, view, "Copy Shift Command", shiftCommand=edited, projectPath="/srv/my app$(x)", shiftCode="PU10")
        token = "'SHIFT_TOKEN=dock er''s-t0ken'" if WINDOWS else "'SHIFT_TOKEN=dock er'\\''s-t0ken'"
        assert copied(port) == edited.replace("SHIFT_TOKEN=••••••••", token) and "Command copied" in notice(view)
        assert not hosted(port, "host.window.visibility")
        view = change(port, session, view, "projectPath", "")
        assert fields(view)["shiftCommand"]["error"] == "Enter the path of the project" and shown() == ""
        press(port, session, view, "Copy Shift Command", error="Nothing to Copy", shiftCommand="")
        session, view = port.open("generate-shift", preferences={"dockerToken": "plain-t0ken", "mountOption": "Z", "closeAfterCopy": True})
        assert ":/project:Z" in shown() and "GIT_" not in shown()
        press(port, session, view, "Copy Shift Command", shiftCommand=shown())
        assert " -e SHIFT_TOKEN=plain-t0ken shift" in copied(port) and port.calls[-1] == ("host.window.visibility", {"visible": False})
        assert "t0ken" not in json.dumps(port.replies)


# --- Diki Translate ---------------------------------------------------------------------------

def test_diki(data):
    def suggest(query, *_):
        assert query["langpair"] == "en::pl"
        return ["cat", "category", " cat\u0007fish ", 5, "cat"] if query["q"] == "cat" else [] if query["q"] == "żółw" else {"changed": True}
    site = Site({"GET www.diki.pl/dictionary/autocomplete": suggest})
    with drive(data, "raycast-diki", site) as port:
        session, view = port.open("index")
        assert "Search Diki" in says(view) and not site.calls
        view = port.search(session, " cat ")
        assert titles(view) == ["cat", "category", "catfish"] and sections(view) == ["Results"]
        press(port, session, view, "Open in Browser", "category")
        assert opened(port) == ["https://www.diki.pl/?q=category"]
        view = port.search(session, "żółw")
        assert titles(view) == ["żółw"] and "Remove from History" not in offers(view, "żółw")
        press(port, session, view, "Copy URL to Clipboard", "żółw")
        assert copied(port) == "https://www.diki.pl/?q=%C5%BC%C3%B3%C5%82w"
        press(port, session, view, "Open in Browser", "żółw")
        press(port, session, view, "Open in Browser", "żółw")
        for down, words in [((503, "<h1>"), "HTTP 503"), ((200, "no"), "not valid JSON"), (None, "Unreadable Answer")]:
            site.down = down
            view = port.search(session, "other")
            assert words in says(view) and view["root"]["props"]["__hasServerSearch"] is True
        view = port.search(session, "")
        assert titles(view) == ["żółw", "category"] and sections(view) == ["History"]
        view = press(port, session, view, "Remove from History", "żółw")
        assert titles(view) == ["category"] and not asked(port)
    with drive(data, "raycast-diki", site) as port:
        session, view = port.open("index")
        assert titles(view) == ["category"]
        port.say["response"] = 0
        press(port, session, view, "Clear All History")
        assert len(asked(port)) == 1 and titles(port.open("index")[1]) == ["category"]
        port.say["response"] = 1
        view = press(port, session, view, "Clear All History")
        assert len(asked(port)) == 2 and asked(port)[0]["buttons"] == ["Cancel", "Clear"] and "Search Diki" in says(view)


# --- DevPod -----------------------------------------------------------------------------------

DEVPOD = r'''
import pathlib
folder, args = pathlib.Path(__file__).parent, sys.argv[1:]
store = folder / "workspaces.json"
known = json.loads(store.read_text())
mode = (folder / "mode").read_text() if (folder / "mode").exists() else ""
if mode == "broken" or mode == args[0]:
    sys.stderr.write("\x1b[31mfatal\x1b[0m\n\ncannot reach docker\n")
    sys.exit(1)
if args[0] == "ls":
    print("no json" if mode == "odd" else json.dumps([{"id": name, "provider": {"name": "docker", "options": {"API_TOKEN": {"value": "cloud-s3cret"}, "PATH": {"value": "docker"}}},
                                                       "source": {"gitRepository": "https://git.example.com/a.git"}, "lastUsed": "2026-01-02T03:04:05Z"} for name in known] + [{"id": "--all"}, 5]))
elif args[0] == "status":
    if known[args[1]] == "?":
        sys.exit(1)
    print(json.dumps({"id": args[1], "provider": "docker", "state": known[args[1]]}))
elif args[0] == "logs":
    print("line one ``` \x1b[32mgreen\x1b[0m")
    sys.stderr.write("to the other output\n")
else:
    if args[0] == "delete":
        del known[args[1]]
    else:
        known[args[1]] = {"up": "Running", "stop": "Stopped"}[args[0]]
    store.write_text(json.dumps(known))
'''


def test_devpod(data):
    tools = FakeTools(data, devpod=DEVPOD)
    program = tools.folder / "devpod"
    if WINDOWS:
        program = tools.folder / "devpod.cmd"
        program.write_text(f'@"{sys.executable}" -IB "%~dp0devpod" %*\n', encoding="utf-8")
    (tools.folder / "workspaces.json").write_text(json.dumps({"api": "Running", "web-app": "Stopped", "odd one": "?"}))
    mode = tools.folder / "mode"
    ran = lambda: [args[1:] for args in tools.calls() if args[1] not in ("ls", "status")]  # noqa: E731
    with drive(data, "devpod") as port:
        for path in ["", "/no/such/program", "no-such-program-here"]:
            setup(port, "workspaces-manage", "DevPod Not Found", "Open DevPod Website", preferences={"devPodPath": path})
        session, view = port.open("workspaces-manage", preferences={"devPodPath": str(program)})
        assert titles(view) == ["api", "web-app", "odd one"]
        assert [item(view, row)["subtitle"][:15] for row in titles(view)] == ["Status: Running", "Status: Stopped", "The status is n"]
        assert offers(view, "api")[:3] == ["View Details", "Stop", "Delete"] and offers(view, "web-app")[1] == "Start" and offers(view, "odd one")[0] == "Start"
        assert extras(view, "api") == ["Provider: docker"] and ["status", "odd one", "--output", "json"] in [args[1:] for args in tools.calls()]

        port.say["response"] = 0
        press(port, session, view, "Stop", "api")
        press(port, session, view, "Delete", "web-app")
        assert [params["buttons"][1] for params in asked(port)] == ["Stop", "Delete"] and not ran()
        port.say["response"] = 1
        view = press(port, session, view, "Stop", "api")
        assert "stopped" in notice(view) and item(view, "api")["subtitle"] == "Status: Stopped"
        view = press(port, session, view, "Start", "web-app")
        assert "started" in notice(view) and item(view, "web-app")["subtitle"] == "Status: Running" and len(asked(port)) == 3
        view = press(port, session, view, "Delete", "odd one")
        assert titles(view) == ["api", "web-app"] and ran() == [["stop", "api"], ["up", "web-app"], ["delete", "odd one"]]
        mode.write_text("up")
        view = press(port, session, view, "Start", "api", error="Not Started: fatal cannot reach docker")
        mode.unlink()

        view = press(port, session, view, "View Details", "web-app")
        assert "line one ``` green" in says(view) and "to the other output" in says(view) and facts(view)["State"] == "Running"
        assert facts(view)["Source"] == "https://git.example.com/a.git" and "\u001b" not in says(view)
        mode.write_text("logs")
        view = press(port, session, view, "Reload Details")
        assert "logs could not be read. fatal cannot reach docker" in says(view)
        view = back(port, session, view)
        for state, words in [("broken", "fatal cannot reach docker"), ("odd", "Unreadable Answer")]:
            mode.write_text(state)
            view = press(port, session, view, "Reload List" if titles(view) else "Refresh")
            assert words in says(view)
        mode.unlink()
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["api", "web-app"] and titles(port.search(session, "web")) == ["web-app"]
        view = port.search(session, "")

        view = press(port, session, view, "Create New Workspace")
        form = {"use-third-party-image": False, "third-party-images": "https://github.com/devcontainers/images/tree/main/src/go"}
        for wrong in ["", "--help", "a\nb"]:
            view = press(port, session, view, "Create Workspace", error="Enter an address", **{**form, "image-path": wrong})
        view = press(port, session, view, "Create Workspace", **{**form, "image-path": "/srv/it's; ls"})
        press(port, session, view, "Copy Command to Clipboard")
        assert copied(port) == ("devpod up '/srv/it''s; ls'" if WINDOWS else "devpod up '/srv/it'\\''s; ls'")
        view = press(port, session, back(port, session, view), "Create Workspace", **{**form, "use-third-party-image": True, "image-path": ""})
        press(port, session, view, "Copy Command to Clipboard")
        assert copied(port) == "devpod up https://github.com/devcontainers/images/tree/main/src/go"
        assert "cloud-s3cret" not in json.dumps(port.replies), "a key of the provider was shown"
        # Looking around and writing a command starts nothing else.
        logs = ["logs", "--debug", "web-app"]
        assert ran() == [["stop", "api"], ["up", "web-app"], ["delete", "odd one"], ["up", "api"], logs, logs], ran()


# --- Rocket.Chat ------------------------------------------------------------------------------

CHAT = {"baseUrl": "https://chat.example.com/", "userId": "me-id", "accessToken": "chat-s3cret"}


class RocketChat(Site):
    def __init__(self, version=7, host="chat.example.com"):
        self.version, self.status = version, "online"
        room = lambda name, kind="c", **more: {"_id": f"id-{name}", "name": name, "t": kind, "usersCount": 2, **more}  # noqa: E731
        lists = {"teams": [room("Design", "p"), room("Sales")], "channels": [room(f"room {n}", belongsTo="Design" if n else "") for n in range(60)]}

        def directory(query, *_):
            if self.version >= 9 and "query" in query:
                return 400, {"success": False, "error": "error-query-param-not-allowed"}
            if self.version < 7 and "type" in query and "query" in query:
                return 400, {"success": False}
            if self.version < 7 and "query" not in query:
                return 400, {"success": False}
            rows, start = lists[json.loads(query["query"])["type"] if "query" in query else query["type"]], int(query["offset"])
            return {"success": True, "result": rows[start:start + int(query["count"])], "total": len(rows)}
        people = [{"_id": "u1", "name": "Ann Smith", "username": "ann", "status": "away", "active": True}, {"_id": "u2", "name": "Bob", "username": "bob", "status": "offline", "active": False}]
        chats = [{"_id": "me-idu1", "usernames": ["me", "ann"]}, {"_id": "group", "usernames": ["me", "ann", "bob"]}]
        routes = {
            "GET users.info": {"success": True, "user": {"username": "me"}}, "GET directory": directory, "GET users.list": {"success": True, "users": people, "total": 2},
            "GET im.list": {"success": True, "ims": chats, "total": 2}, "POST im.create": lambda q, sent, h: {"success": True, "room": {"rid": "me-id " + sent["username"]}},
            "GET users.getStatus": lambda *_: {"success": True, "status": self.status}, "POST users.setStatus": self.set,
        }
        super().__init__({f"{key.split()[0]} {host}/api/v1/{key.split()[1]}": self.signed(answer) for key, answer in routes.items()})

    def set(self, _, sent, headers):
        self.status = sent["status"]
        return {"success": True}

    @staticmethod
    def signed(answer):
        def check(query, body, headers):
            if (headers.get("x-auth-token"), headers.get("x-user-id")) != ("chat-s3cret", "me-id"):
                return 401, {"status": "error"}
            return answer(query, body, headers) if callable(answer) else answer
        return check


def test_rocket_chat_search(data):
    site = RocketChat()
    with drive(data, "rocket-chat", site, ["chat-s3cret", "wrong-token"]) as port:
        setup(port, "search", "Rocket.Chat Address Missing")
        setup(port, "search", "http://", preferences={**CHAT, "baseUrl": "http://chat.example.com"})
        setup(port, "search", "Access Token Missing", preferences={**CHAT, "accessToken": ""})
        assert not site.calls
        assert "Not Signed In" in says(port.open("search", preferences={**CHAT, "accessToken": "wrong-token"})[1])
        session, view = fails_then_recovers(port, site, "search", preferences=CHAT)
        assert sections(view) == ["Teams 2", "Channels 60", "Direct Messages"] and titles(view)[-2:] == ["ann", "ann, bob"]
        assert extras(view, "room 1") == ["2 users"] and item(view, "room 1")["subtitle"] == "Design" and extras(view, "ann") == ["away"]
        for row, address in [("Design", "group/Design"), ("Sales", "channel/Sales"), ("room 7", "channel/room%207"), ("ann, bob", "direct/group")]:
            press(port, session, view, "Chat", row)
            assert opened(port)[-1] == f"https://chat.example.com/{address}"
        view = port.search(session, "an")
        assert titles(view) == ["ann"] and sections(view) == ["Users"]
        press(port, session, view, "Chat", "ann")
        assert opened(port)[-1] == "https://chat.example.com/direct/me-id%20ann" and site.calls[-1].sent == {"username": "ann"}
        site.down = (503, {})
        count = len(site.calls)
        press(port, session, view, "Chat", "ann", error="HTTP 503")
        assert len(site.calls) == count + 1
        assert "Nothing here matches" in says(port.search(session, "bob"))


def test_rocket_chat_versions(data):
    """Servers of every age, and a server at home without https."""
    home = {**CHAT, "baseUrl": "http://192.168.1.20:3000"}
    for version in [6, 9]:
        site = RocketChat(version, "192.168.1.20")
        with drive(data, "rocket-chat", site, ["chat-s3cret"]) as port:
            session, view = port.open("search", preferences=home)
            assert sections(view) == ["Teams 2", "Channels 60", "Direct Messages"], (version, says(view))
            assert all(not isinstance(row["icon"]["source"] if isinstance(row["icon"], dict) else "", str) or "avatar" not in json.dumps(row["icon"]) for row in items(view))
            press(port, session, view, "Chat", "Sales")
            assert opened(port) == ["http://192.168.1.20:3000/channel/Sales"]


def test_rocket_chat_status(data):
    site = RocketChat()
    with drive(data, "rocket-chat", site, ["chat-s3cret"]) as port:
        session, view = fails_then_recovers(port, site, "set-status", preferences=CHAT)
        assert titles(view) == ["Online", "Away", "Busy", "Offline"] and item(view, "Online")["subtitle"] == "Current status"
        view = press(port, session, view, "Set Status", "Busy")
        assert site.status == "busy" and site.calls[-1].sent == {"message": "My status update", "status": "busy"}
        assert "Status set" in notice(view) and item(view, "Busy")["subtitle"] == "Current status" and item(view, "Online")["subtitle"] == ""
        site.down = (429, {})
        view = press(port, session, view, "Set Status", "Away", error="limits")
        assert item(view, "Busy")["subtitle"] == "Current status" and site.status == "busy"


# --- uNoGS ------------------------------------------------------------------------------------

def test_unogs(data):
    host = "unogs-unogs-v1.p.rapidapi.com"

    def keyed(answer):
        return lambda query, body, headers: answer(query) if headers.get("x-rapidapi-key") == "rapid-s3cret" and headers["x-rapidapi-host"] == host else (403, {"message": "no"})
    films = [{"netflix_id": 123, "title": "Tom &amp; <b>Jerry</b>", "title_type": "movie", "year": "2021", "title_date": "2026-01-05", "synopsis": "Cat &#39;n&#39; mouse", "runtime": 6060, "rating": "3.5",
              "imdb_id": "tt1", "poster": "https://img.example.com/p.jpg"},
             {"netflix_id": "../x", "title": "Сериал", "title_type": "series", "year": 2019}, {"title": ""}, 7]
    site = Site({
        f"GET {host}/search/titles": keyed(lambda query: {"results": films} if query == {"order_by": "date", "title": "tom & jerry"} else {"Object": {"total": 0}}),
        f"GET {host}/title/countries": keyed(lambda query: {"results": [{"country": "Japan", "country_code": "JP", "audio": "Japanese,English", "subtitle": ""}]} if query["netflix_id"] == "123" else {"results": []}),
    })
    settings = {"rapidApiKey": "rapid-s3cret"}
    with drive(data, "unogs", site, ["rapid-s3cret", "wrong-key"]) as port:
        for key, words in [("", "RapidAPI Key Missing"), ("wrong-key", "Key Not Accepted")]:
            session, view = port.open("index", preferences={"rapidApiKey": key})
            view = press(port, session, view, "Search on uNoGS", title="x")
            assert words in says(view)
            press(port, session, view, "Get a RapidAPI Key")
        session, view = port.open("index", preferences=settings)
        view = press(port, session, view, "Search on uNoGS", error="Enter a title", title=" ")
        assert fields(view)["title"]["error"]
        site.down = (503, "<h1>")
        view = press(port, session, view, "Search on uNoGS", title=" tom & jerry ")
        for down, words in [((200, "x"), "HTTP 503"), ((429, {}, {"Retry-After": "60"}), "not valid JSON"), ((200, []), "limits"), (None, "Unexpected Answer")]:
            assert words in says(view)
            site.down = down
            view = press(port, session, view, "Refresh")
        assert titles(view) == ["Tom & <b>Jerry</b>", "Сериал"] and extras(view, "Сериал") == ["2019"]
        assert offers(view, "Сериал") == ["Show Details"] and titles(port.search(session, "tt1")) == ["Tom & <b>Jerry</b>"]
        view = port.search(session, "")
        press(port, session, view, "Open in Browser", "Tom & <b>Jerry</b>")
        assert opened(port)[-1] == "https://www.netflix.com/title/123"
        view = press(port, session, view, "Show Details", "Tom & <b>Jerry</b>")
        assert "🇯🇵 Japan\n  - Audio: Japanese, English\n  - Subtitles: None listed" in says(view) and "Cat 'n' mouse" in says(view)
        assert facts(view) == {"Type": "Movie", "Year": "2021", "Length": "101 min", "Rating": "3.5/5", "Added": "2026-01-05", "IMDb ID": "tt1"}
        view = press(port, session, back(port, session, view), "Show Details", "Сериал")
        assert "No country has it" in says(view)
        view = back(port, session, back(port, session, view))
        assert fields(view)["title"]["defaultValue"] == " tom & jerry "
        assert "No Results" in says(press(port, session, view, "Search on uNoGS", title="nothing"))


# --- Logtail ----------------------------------------------------------------------------------

STACK = "telemetry.betterstack.com/api"


class Logtail(Site):
    def __init__(self, sources=2):
        self.names, self.rows = [f"Source {n}" for n in range(sources)], [
            {"dt": "2026-05-04 10:00:00.5", "raw": json.dumps({"message": "\x1b[31mПлохо 😀\x1b[0m \"x\"", "level": "error", "host": "web-1", "app": {"name": "shop"}, "_app": "store"})},
            {"dt": "2026-05-04 09:00:00", "raw": {"message": "fine"}}, {"dt": "x", "raw": "{}"}, 5]

        def sources(query, *_):
            page = int(query["page"])
            rows = [{"id": str(n), "attributes": {"name": name, "token": "source-s3cret"}} for n, name in enumerate(self.names)]
            return {"data": rows[page - 1:page], "pagination": {"next": "https://evil.example.com/" if page < len(rows) else None}}

        def query(_, sent, headers):
            if int(sent["source_id"]) >= len(self.names):
                return 404, {"errors": "Source not found"}
            if "broken" in sent["query"]:
                return 422, {"errors": "Too much <b>data</b>"}
            return {"data": {"attributes": {"rows": self.rows}}}
        super().__init__({f"GET {STACK}/v7/sources": self.signed(sources), f"POST {STACK}/v3/query": self.signed(query)})

    @staticmethod
    def signed(answer):
        return lambda query, sent, headers: answer(query, sent, headers) if headers.get("authorization") == "Bearer stack-s3cret" else (401, {"errors": "Invalid"})


STACK_KEY = {"logtailApiKey": " stack-s3cret "}
START = "SELECT dt, raw FROM {{source}} WHERE dt >= {{start_time}} AND dt < {{end_time}}"


def test_logtail_queries(data):
    site = Logtail()
    with drive(data, "logtail", site, ["stack-s3cret", "source-s3cret", "wrong-token"]) as port:
        setup(port, "query-logs", "API Token Missing", "Open the API Docs")
        setup(port, "query-logs", "Invalid API Token", preferences={"logtailApiKey": "wrong-token"})
        session, view = fails_then_recovers(port, site, "query-logs", preferences=STACK_KEY)
        assert titles(view) == ["Source 0", "Source 1"] and titles(port.search(session, "1")) == ["Source 1"]
        view = press(port, session, port.search(session, ""), "Query by Source", "Source 1")
        assert site.calls[-1].sent == {"source_id": "1", "source_type": "logs", "query": START + " ORDER BY dt DESC LIMIT 200", "start_time": "now-24h"}
        assert titles(view) == ['Плохо 😀 "x"', "fine"] and extras(view, titles(view)[0])[:2] == ["error", "web-1"] and extras(view, "fine")[0] == "info"
        view = port.search(session, "level=error AND host:web")
        text = site.calls[-1].sent["query"]
        assert text.startswith(START + " AND (ifNull(JSONExtract(raw, 'level', 'Nullable(String)'), '') = 'error' AND positionCaseInsensitiveUTF8(") and sections(view) == ["Logs for level=error AND host:web"]
        view = choose(port, session, view, "now-1h")
        assert site.calls[-1].sent["start_time"] == "now-1h" and site.calls[-1].sent["query"] == text
        view = press(port, session, view, "Save Query")
        assert "Query saved" in notice(view)
        log = titles(view)[0]
        for title, wanted in [("Copy Host", "web-1"), ("Copy Message", log)]:
            press(port, session, view, title, log)
            assert copied(port) == wanted
        view = press(port, session, view, "Copy Raw Log", log)
        assert json.loads(copied(port))["host"] == "web-1"
        view = press(port, session, view, "Query for Message", log)
        assert "'Плохо 😀 \"x\"') > 0" in site.calls[-1].sent["query"] and site.calls[-1].sent["start_time"] == "now-1h"
        view = back(port, session, view)
        view = port.search(session, "broken")
        assert "Query Not Run Too much <b>data</b>" in says(view)
        site.rows = []
        assert "No Logs Found" in says(port.search(session, "level=x"))
        site.down = (200, {"data": []})
        view = port.search(session, "level=y")
        assert "Unexpected Answer" in says(view)
        site.down = (403, {})
        assert "No Access" in says(press(port, session, view, "Refresh"))
        site.down = None

        session, view = port.open("saved-queries", preferences=STACK_KEY)
        assert titles(view) == ["level=error AND host:web"]
        press(port, session, view, "Query", titles(view)[0])
        session, view = port.open("saved-queries", preferences=STACK_KEY)
        view = press(port, session, view, "Remove Query", titles(view)[0])
        assert "Query removed" in notice(view) and "No Saved Queries" in says(view)


def test_logtail_default_source(data):
    site = Logtail()
    with drive(data, "logtail", site, ["stack-s3cret"]) as port:
        session, view = port.open("query-logs", preferences=STACK_KEY)
        view = press(port, session, view, "Set Default", "Source 1")
        assert "Default source set" in notice(view) and extras(view, "Source 1") == ["Default"]
        count = len(site.sent("sources"))
        session, view = port.open("query-logs", preferences=STACK_KEY)
        assert site.calls[-1].sent["source_id"] == "1" and len(site.sent("sources")) == count
        view = press(port, session, view, "View Sources")
        view = press(port, session, view, "Query by Source", "Source 0")
        assert site.calls[-1].sent["source_id"] == "0" and "Source selected" in notice(view)
        # The default source was deleted: the choice comes back instead of a dead end.
        site.names = site.names[:1]
        session, view = port.open("query-logs", preferences=STACK_KEY)
        assert titles(view)[1] == "fine" and site.calls[-1].sent["source_id"] == "0"
        site.names = []
        session, view = port.open("query-logs", preferences=STACK_KEY)
        assert "No Sources" in says(view)
        site.names = ["A", "B"]
        session, view = port.open("query-logs", preferences=STACK_KEY)
        view = press(port, session, press(port, session, view, "View Sources"), "Remove Default", "B")
        assert "Default source removed" in notice(view) and titles(port.open("query-logs", preferences=STACK_KEY)[1]) == ["A", "B"]


def test_logtail_tags(data):
    site = Logtail(1)
    with drive(data, "logtail", site, ["stack-s3cret"]) as port:
        session, view = port.open("metadata")
        assert "No Metadata Tags" in says(view)
        view = press(port, session, view, "Add Metadata Tag")
        view = press(port, session, view, "Save Metadata Tag", error="Enter the name of a field", key=" ", label="x", color="red")
        assert fields(view)["label"]["defaultValue"] == "x"
        view = press(port, session, view, "Save Metadata Tag", key="app.name", label="Shop", color="red")
        assert titles(view) == ["Shop"] and item(view, "Shop")["subtitle"] == "app.name"
        session, view = port.open("add-metadata")
        press(port, session, view, "Open Logtail API Docs")
        view = press(port, session, view, "Save Metadata Tag", error="already", key="app.name", label="", color="blue")
        view = press(port, session, view, "Save Metadata Tag", key="level", label="", color="blue")
        assert titles(view) == ["Shop", "level"] and "Metadata tag saved" in notice(view)
        view = press(port, session, view, "Edit Metadata Tag", "level")
        assert fields(view)["key"]["defaultValue"] == "level"
        view = press(port, session, view, "Save Metadata Tag", key="level", label="How Bad", color="blue")
        assert titles(view) == ["Shop", "How Bad"]
        session, view = port.open("query-logs", preferences=STACK_KEY)
        view = press(port, session, view, "Show Details", titles(view)[0])
        assert tags(view) == {"Log Level": ["error"], "Shop": ["shop"], "How Bad": ["error"]}
        assert facts(view) == {"Logtail App": "store", "Host": "web-1", "Timestamp": "2026-05-04T10:00:00.500Z"} and 'Плохо 😀 "x"' in says(view)
        session, view = port.open("metadata")
        view = press(port, session, view, "Remove Metadata Tag", "Shop")
        assert titles(view) == ["How Bad"]


# --- Foodle Recipes ---------------------------------------------------------------------------

RESULTS = """<main><div id="results"><a href="https://cook.example.com/soup?a=1&amp;b=2"><h2>Tomato &amp; <b>Basil</b> Soup</h2><time>40m</time><cite>cook.example.com</cite></a>
<a href="https://plain.example.com/">Plain page</a><a href="https://gone.example.com/x">Gone</a></div></main>"""
SOUP = """<html><script type="application/ld+json">{"@graph":[{"@type":"Recipe","name":"Soup","description":"Warm &amp; red","image":["https://img.example.com/s.jpg"],
"recipeIngredient":["2 tomatoes","1 *basil*"],"recipeInstructions":[{"@type":"HowToStep","text":"Cook."},{"@type":"HowToStep","text":"Eat."}],"prepTime":"PT10M","totalTime":"PT1H","author":{"name":"Ann"}}]}</script></html>"""


def test_foodle(data):
    site = Site({
        "GET foodle.recipes/": lambda query, *_: (200, RESULTS if query["q"] in ("soup", "tomato, basil") else '<main><div id="results"></div></main>'),
        "GET cook.example.com/soup": (301, "", {"Location": "/cook.example.com/new"}), "GET cook.example.com/new": (200, SOUP), "GET plain.example.com/": (200, "<h1>Hi</h1>"),
    })
    with drive(data, "foodle-recipes", site) as port:
        session, view = port.open("recipe-with", arguments={"ingredients": "tomato, basil"})
        assert site.calls[-1].query == {"f": "i", "q": "tomato, basil"} and view["root"]["props"]["searchText"] == "tomato, basil"
        assert titles(view) == ["Tomato & Basil Soup", "Plain page", "Gone"]
        session, view = port.open("recipe-for")
        assert "Search Foodle" in says(view) and len(site.calls) == 1
        for down, words in [((503, "<h1>"), "HTTP 503"), ((200, "<html>new</html>"), "Unexpected Page")]:
            site.down = down
            view = port.search(session, "soup")
            assert words in says(view) and view["root"]["props"]["__hasServerSearch"] is True
        site.down = None
        view = press(port, session, view, "Refresh")
        soup = "Tomato & Basil Soup"
        assert site.calls[-1].query == {"f": "t", "q": "soup"} and (item(view, soup)["subtitle"], extras(view, soup)) == ("cook.example.com", ["40m"])
        press(port, session, view, "Open in Browser", soup)
        press(port, session, view, "Copy Link", soup)
        assert opened(port) == [copied(port)] == ["https://cook.example.com/soup?a=1&b=2"]
        view = press(port, session, view, "Preview", soup)
        assert all(part in says(view) for part in ["Warm & red", "- 1 *basil*", "2. Eat.", "https://img.example.com/s.jpg"])
        assert facts(view) == {"Author": "Ann", "Prep Time": "10 minutes", "Total Time": "1 hour"}
        view = press(port, session, back(port, session, view), "Preview", "Plain page")
        assert "no recipe that can be read here" in says(view)
        view = press(port, session, back(port, session, view), "Preview", "Gone")
        assert "Page Not Available" in says(view) and "HTTP 404" in says(view)
        press(port, session, view, "Open in Browser")
        assert opened(port)[-1] == "https://gone.example.com/x"
        assert titles(back(port, session, view))[0] == soup
        assert "Nothing here matches" in says(port.search(session, "nothing"))


# --- UploaderX --------------------------------------------------------------------------------

def signature(secret, region, stamp, parts):
    """Signature Version 4, from Amazon's description. `parts` are the lines of the request."""
    text = "\n".join(["AWS4-HMAC-SHA256", stamp, f"{stamp[:8]}/{region}/s3/aws4_request", sha("\n".join(parts).encode())])
    key = ("AWS4" + secret).encode()
    for part in [stamp[:8], region, "s3", "aws4_request", text]:
        key = hmac.new(key, part.encode(), hashlib.sha256).digest()
    return key.hex()


class Bucket:
    """A storage compatible with S3 that takes nothing with a wrong signature."""

    def __init__(self, secret, region="us-east-1", port=""):
        self.secret, self.region, self.port = secret, region, port
        self.files, self.calls, self.quiet, self.refuse = {}, [], False, None

    def __call__(self, method, host, path, query, headers, body):
        headers = {name.lower(): value for name, value in headers.items()}
        self.calls.append((method, unquote(path)))
        found = re.fullmatch(r"AWS4-HMAC-SHA256 Credential=AKID/\d{8}/(\S+)/s3/aws4_request, SignedHeaders=(\S+), Signature=(\w+)", headers["authorization"])
        names = found[2].split(";")
        signed = "".join(f"{name}:{host + self.port if name == 'host' else headers[name]}\n" for name in names)
        good = signature(self.secret, self.region, headers["x-amz-date"], [method, path, query, signed, found[2], headers["x-amz-content-sha256"]])
        assert {"host", "x-amz-date", "x-amz-content-sha256"} <= set(names)
        if (found[1], found[3]) != (self.region, good):
            return 403, b"" if method == "HEAD" else "<Error><Code>SignatureDoesNotMatch</Code></Error>"
        if method == "HEAD":
            return 403 if self.quiet else 200 if unquote(path) in self.files else 404, b""
        assert method == "PUT" and sha(body) == headers["x-amz-content-sha256"] and int(headers["content-length"]) == len(body)
        if self.refuse and self.refuse in path:
            return 400, "<Error><Code>AccessControlListNotSupported</Code></Error>"
        if "lost" in path:
            raise ConnectionError("the connection ends without an answer")
        self.files[unquote(path)] = (body, headers)
        return 200, b""


S3 = {"displayName": "My S3", "accessKeyId": "AKID", "bucket": "pics", "secretAccessKey": "s3cret/Key+1", "endpoint": "", "region": "", "domain": "", "defaultPath": "up loads/", "accessLevel": "public"}


def add_provider(port, kind="s3", **values):
    session, view = port.open("manage-cloud-providers")
    view = press(port, session, view, "Add Provider")
    if kind != "s3":
        view = change(port, session, view, "providerType", kind)
    if values.get("accessLevel") == "private":
        view = change(port, session, view, "accessLevel", "private")
    view = press(port, session, view, "Add Provider", **values)
    assert "Provider added" in notice(view)
    return session, view


def test_uploaderx_providers(data):
    with drive(data, "uploaderx", secrets=[S3["secretAccessKey"], "an0ther-key", "bunny-key-1"]) as port:
        session, view = port.open("manage-cloud-providers")
        assert "No Providers" in says(view)
        view = press(port, session, view, "Add Provider")
        assert "domain" in fields(view) and "encrypted" in lines(view)
        view = press(port, session, view, "Add Provider", error="Enter the", **{**S3, "displayName": "", "endpoint": "http://s3.example.com"})
        assert fields(view)["displayName"]["error"] and "http://" in fields(view)["endpoint"]["error"] and fields(view)["bucket"]["defaultValue"] == "pics"
        assert fields(view)["secretAccessKey"]["defaultValue"] == ""
        view = change(port, session, view, "accessLevel", "private")
        assert "domain" not in fields(view)
        view = change(port, session, view, "accessLevel", "public")
        view = press(port, session, view, "Add Provider", **S3)
        assert titles(view) == ["My S3"] and extras(view, "My S3") == ["Public"]
        assert item(view, "My S3")["subtitle"] == "S3: bucket “pics”, folder “up loads” at pics.s3.us-east-1.amazonaws.com"

        view = press(port, session, view, "Edit Provider", "My S3")
        assert "providerType" not in fields(view) and fields(view)["accessKeyId"]["defaultValue"] == "AKID"
        assert fields(view)["secretAccessKey"]["defaultValue"] == "" and "keep" in fields(view)["secretAccessKey"]["placeholder"]
        view = press(port, session, view, "Save Changes", **{**S3, "displayName": "Pictures", "secretAccessKey": "an0ther-key"})
        assert titles(view) == ["Pictures"] and "Provider updated" in notice(view)
        view = press(port, session, view, "Duplicate Provider", "Pictures")
        assert fields(view)["displayName"]["defaultValue"] == "Pictures (Copy)"
        view = back(port, session, view)
        assert titles(view) == ["Pictures", "Pictures (Copy)"]
        view = press(port, session, view, "Set as Default", "Pictures (Copy)")
        assert extras(view, "Pictures (Copy)") == ["Default", "Public"] and "Set as Default" not in offers(view, "Pictures (Copy)")
        view = press(port, session, view, "Set as Default", "Pictures")
        assert extras(view, "Pictures (Copy)") == ["Public"]
        port.say["response"] = 0
        press(port, session, view, "Delete Provider", "Pictures")
        assert titles(port.open("manage-cloud-providers")[1]) == ["Pictures", "Pictures (Copy)"]
        port.say["response"] = 1
        view = press(port, session, view, "Delete Provider", "Pictures")
        assert titles(view) == ["Pictures (Copy)"] and len(asked(port)) == 2 and "Pictures" in asked(port)[1]["title"]
        _, view = add_provider(port, "bunnycdn", displayName="Bunny", storageZone="zone", apiKey="bunny-key-1", storageEndpoint="uk.storage.bunnycdn.com", pullZoneDomain="", defaultPath="", accessLevel="public")
        assert item(view, "Bunny")["subtitle"] == "BunnyCDN: storage zone “zone” at uk.storage.bunnycdn.com"
    with drive(data, "uploaderx") as port:
        assert titles(port.open("manage-cloud-providers")[1]) == ["Pictures (Copy)", "Bunny"]


def test_uploaderx_public_files(data):
    bucket = Bucket(S3["secretAccessKey"])
    files = data / "files"
    files.mkdir()
    photo, notes, lost = files / "Фото 1+2.png", files / "notes.txt", files / "lost.txt"
    for file, content in [(photo, bytes(range(256)) * 3000), (notes, b"hello"), (lost, b"x")]:
        file.write_bytes(content)
    with drive(data, "uploaderx", bucket, [S3["secretAccessKey"]]) as port:
        session, view = port.open("upload-files")
        assert "No Cloud Providers" in says(view)
        view = press(port, session, view, "Manage Cloud Providers")
        view = press(port, session, press(port, session, view, "Add Provider"), "Add Provider", **S3)
        view = back(port, session, view)
        shown = fields(view)
        assert "expiry" not in shown and "bucket “pics”, folder “up loads”" in lines(view) and "Everybody with a link" in lines(view)
        for chosen, words in [([], "Choose at least one file"), ([str(files)], "is not a file"), ([str(files / "gone")], "was not found")]:
            view = press(port, session, view, "Upload", error=words, files=chosen)
        assert not bucket.calls

        view = press(port, session, view, "Upload", files=[str(photo)])
        link = "https://pics.s3.us-east-1.amazonaws.com/up%20loads/%D0%A4%D0%BE%D1%82%D0%BE%201%2B2.png"
        body, headers = bucket.files["/up loads/Фото 1+2.png"]
        assert body == photo.read_bytes() and (headers["content-type"], headers["content-disposition"], headers["x-amz-acl"]) == ("image/png", "inline", "public-read")
        assert copied(port) == link and "Link copied" in notice(view) and not asked(port)
        about = facts(view, photo.name)
        assert (about["Access"], about["Provider"], about["Stored As"]) == ("Public", "My S3", "up loads/Фото 1+2.png") and "Expiry" not in about

        # The same name again: nothing is replaced without a yes, and there is one question for all files.
        photo.write_bytes(b"new")
        session, view = port.open("upload-files")
        port.say["response"] = 0
        press(port, session, view, "Upload", files=[str(photo), str(notes)])
        assert len(asked(port)) == 1 and photo.name in asked(port)[0]["message"] and "notes.txt" not in asked(port)[0]["message"]
        assert len(bucket.files) == 1 and bucket.files["/up loads/Фото 1+2.png"][0] == body
        port.say["response"] = 1
        copies = len(hosted(port, "host.clipboard.write"))
        view = press(port, session, view, "Upload", files=[str(photo), str(notes)])
        assert titles(view) == [photo.name, "notes.txt"] and "2 files uploaded" in notice(view) and bucket.files["/up loads/Фото 1+2.png"][0] == b"new"
        assert len(asked(port)) == 2 and len(hosted(port, "host.clipboard.write")) == copies
        press(port, session, view, "Copy Link", "notes.txt")
        assert copied(port) == "https://pics.s3.us-east-1.amazonaws.com/up%20loads/notes.txt"
        press(port, session, view, "Open in Browser", "notes.txt")
        assert opened(port) == [copied(port)]

        # A part of the files fails, all of them fail, and an end nobody saw.
        bucket.refuse = "notes"
        session, view = port.open("upload-files")
        view = press(port, session, view, "Upload", files=[str(notes), str(photo)])
        assert "1 of 2 files uploaded" in notice(view) and sections(view)[-1] == "Not Uploaded" and "Private" in json.dumps(view["root"])
        session, view = port.open("upload-files")
        view = press(port, session, view, "Upload", error="notes.txt: This bucket does not take files that are public", files=[str(notes)])
        view = press(port, session, view, "Upload", error="may still have arrived", files=[str(lost)])
        assert bucket.calls[-2:] == [("HEAD", "/up loads/lost.txt"), ("PUT", "/up loads/lost.txt")]

        # A storage that does not tell whether a file exists.
        bucket.refuse, bucket.quiet = None, True
        port.say["response"], count = 0, len(bucket.files)
        press(port, session, view, "Upload", files=[str(notes)])
        assert "does not tell" in asked(port)[-1]["message"] and len(bucket.files) == count
        twin = data / "other"
        twin.mkdir()
        (twin / "notes.txt").write_bytes(b"other")
        press(port, session, view, "Upload", error="Same Name Twice", files=[str(notes), str(twin / "notes.txt")])

        _, view = port.open("recent-uploads")
        assert titles(view) == [photo.name, photo.name, "notes.txt", photo.name] and sections(view) == ["Recent Uploads"]


def test_uploaderx_private_files(data):
    """Links to private files are signed too, and stop working after the chosen time."""
    bucket = Bucket(S3["secretAccessKey"], "eu-1", ":9000")
    file = data / "plan.pdf"
    file.write_bytes(b"%PDF")
    with drive(data, "uploaderx", bucket, [S3["secretAccessKey"]]) as port:
        assert "No Uploads Yet" in says(port.open("recent-uploads")[1])
        add_provider(port, **{**S3, "accessLevel": "private", "endpoint": "http://192.168.1.9:9000/", "region": "eu-1", "defaultPath": ""})
        session, view = port.open("upload-files")
        assert "The files are private" in lines(view) and fields(view)["expiry"]["defaultValue"] == "518400"
        view = press(port, session, view, "Upload", files=[str(file)], expiry="3600")
        assert "x-amz-acl" not in bucket.files["/pics/plan.pdf"][1]
        link = urlsplit(copied(port))
        assert (link.scheme, link.netloc, link.path) == ("http", "192.168.1.9:9000", "/pics/plan.pdf")
        query, _, mark = link.query.rpartition("&X-Amz-Signature=")
        told = {name: values[0] for name, values in parse_qs(query).items()}
        assert told["X-Amz-Expires"] == "3600" and told["response-content-disposition"] == "inline"
        assert mark == signature(S3["secretAccessKey"], "eu-1", told["X-Amz-Date"], ["GET", link.path, query, "host:192.168.1.9:9000\n", "host", "UNSIGNED-PAYLOAD"])
        assert facts(view, "plan.pdf")["Expiry"] == "1 hour" and facts(view, "plan.pdf")["Access"] == "Private"
        # Whoever reads the files of this computer does not get the links.
        assert not any(mark.encode() in saved.read_bytes() for saved in data.rglob("*") if saved.is_file())
        assert extras(port.open("recent-uploads")[1], "plan.pdf") == ["Expires after 1 hour", "just now"]

        bucket.secret = "changed"
        session, view = port.open("upload-files")
        port.say["response"] = 1
        press(port, session, view, "Upload", error="did not accept the access key", files=[str(file)])


def test_uploaderx_bunny(data):
    stored, state = {}, {"list": 200}

    def zone(method, host, path, query, headers, body):
        headers = {name.lower(): value for name, value in headers.items()}
        assert host == "ny.storage.bunnycdn.com"
        if headers.get("accesskey") != "bunny-key-1":
            return 401, {"HttpCode": 401}
        if method == "GET":
            assert path == "/zone/a/b/"
            return state["list"], [{"ObjectName": name.rsplit("/", 1)[1]} for name in stored]
        stored[unquote(path)] = (body, headers["content-type"])
        return 201, {"HttpCode": 201}
    file = data / "a b.json"
    file.write_bytes(b"{}")
    bunny = {"displayName": "Bunny", "storageZone": "zone", "apiKey": "bunny-key-1", "storageEndpoint": "ny.storage.bunnycdn.com", "pullZoneDomain": "https://pull.b-cdn.net/", "defaultPath": "/a/b/", "accessLevel": "public"}
    with drive(data, "uploaderx", zone, ["bunny-key-1", "wrong-key-2"]) as port:
        add_provider(port, "bunnycdn", **bunny)
        session, view = port.open("upload-files")
        state["list"] = 404
        press(port, session, view, "Upload", files=[str(file)])
        assert stored == {"/zone/a/b/a b.json": (b"{}", "application/json")} and copied(port) == "https://pull.b-cdn.net/a/b/a%20b.json" and not asked(port)
        state["list"], port.say["response"] = 200, 0
        session, view = port.open("upload-files")
        press(port, session, view, "Upload", files=[str(file)])
        assert "Already in the storage" in asked(port)[0]["message"]
        _, view = add_provider(port, "bunnycdn", **{**bunny, "displayName": "Second", "apiKey": "wrong-key-2"})
        session, view = port.open("upload-files")
        second = next(n["props"]["value"] for n in nodes(view["root"]) if n["props"].get("title") == "Second")
        view = change(port, session, view, "provider", second)
        press(port, session, view, "Upload", error="did not accept the API key", files=[str(file)], provider=second)


def test_uploaderx_clipboard(data):
    desk = {}
    bucket = Bucket(S3["secretAccessKey"])

    def read(params):
        return desk.get(params["format"], Exception("nothing there"))
    with drive(data, "uploaderx", bucket, [S3["secretAccessKey"]], {"host.clipboard.read": read}) as port:
        session, view = port.open("upload-clipboard")
        assert "No Cloud Providers" in says(view)
        add_provider(port, **{**S3, "domain": "files.example.com"})
        session, view = port.open("upload-clipboard")
        assert "No Image on the Clipboard" in says(view)
        desk["content"] = {"text": "", "hasFiles": True}
        view = press(port, session, view, "Refresh")
        assert "Files Cannot Be Read" in says(view) and "Upload Files" in says(view) and not bucket.calls
        desk.update(content={"text": "", "hasFiles": False}, image={"data": base64.b64encode(b"\x89PNG picture").decode(), "mimeType": "image/png", "width": 2, "height": 2})
        view = press(port, session, view, "Refresh")
        [(path, (body, headers))] = bucket.files.items()
        assert body == b"\x89PNG picture" and headers["content-type"] == "image/png" and re.fullmatch(r"/up loads/clipboard-\d{4}-\d\d-\d\d-\d{6}\.png", path)
        assert copied(port) == "https://files.example.com/up%20loads/" + path.rsplit("/", 1)[1] and sections(view) == ["Link Copied to the Clipboard"]
        # Looking at the screen again uploads nothing again.
        port.refresh(session)
        port.dispose(session)
        assert len(bucket.files) == 1 and len([call for call in bucket.calls if call[0] == "PUT"]) == 1
        bucket.refuse = "clipboard"
        assert "Not Uploaded" in says(port.open("upload-clipboard")[1])
        bucket.quiet, port.say["response"], puts = True, 0, len(bucket.calls)
        assert "Nothing was uploaded" in says(port.open("upload-clipboard")[1]) and len(bucket.calls) == puts + 1


if __name__ == "__main__":
    run(globals())
