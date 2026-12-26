"""Protocol tests for the productivity-02 lane. Run through tools/remote.py."""
import base64
from contextlib import contextmanager
import hashlib
import io
import json
import os
from pathlib import Path
import socketserver
import struct
import sys
from threading import Event, Thread
import time
from urllib.error import HTTPError
from urllib.parse import parse_qs, urlsplit
from urllib.request import urlopen
import wave

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
import harness  # noqa: E402
from harness import Port, action, items, nodes, run, titles  # noqa: E402

BINS = sys.argv[1]
KEY = "TEST-KEY-0123456789"
DOWN = (500, "oops")
NAMES = {"open": "host.shell.open", "copy": "host.clipboard.write", "read": "host.clipboard.read",
         "paste": "host.clipboard.pasteText", "select": "host.selection.read", "settings": "host.settings.open",
         "confirm": "host.dialog.confirm", "notify": "host.notifications.show", "blur": "host.window.suppressBlur",
         "retain": "host.background.retain", "release": "host.background.release"}
NOTHING = RuntimeError("No text is selected in the focused application")


# ---- Helpers

def web(routes):
    """The fixture server, with header names in lower case for `routes`."""
    return harness.web(lambda method, host, path, raw, headers, body: routes(
        method, host + path, parse_qs(raw), {k.lower(): v for k, v in headers.items()}, json.loads(body or b"null")))


def port_of(slug, data, origin=None, env=None, **effects):
    return Port(BINS, LANE, slug, data, {NAMES[name]: effect for name, effect in effects.items()},
                origin or "http://127.0.0.1:9", env)


def markdown(view):
    return view["root"]["props"]["markdown"]


def plain(text):
    return text.replace("\\", "")


def buttons(view, item=None):
    ids = (item or view["root"]["props"])["actionIds"]
    return [next(a["title"] for a in view["actions"] if a["id"] == i) for i in ids]


def labels(root):
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(root) if n["type"].endswith("Metadata.Label")}


def field(view, name):
    return next(n["props"] for n in nodes(view["root"]) if n["type"].startswith("Form.") and n["props"].get("id") == name)


def row(view, title):
    return next(i for i in items(view) if i["title"] == title)


def beside(view, title):
    """The text and the facts in the panel of a row."""
    node = next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == title)
    return node["children"][0]["props"].get("markdown", ""), labels(node["children"][0])


def texts(item):
    return [a["text"] for a in item.get("accessories") or []]


def blank(view):
    """The empty view of a list: title, description and actions."""
    empty = items(view, "List.EmptyView")[0]
    return empty["title"], empty["description"], buttons(view, empty)


def notice(view):
    return " ".join(e.get("title") or "" for e in view.get("effects") or [])


def calls(port, name):
    return [params for method, params in port.calls if method == NAMES[name]]


def finished(view):
    return not view["root"]["props"].get("isLoading")


def until(port, session, check=finished, seconds=15):
    """Redraws like the app does after `invalidate`, until the view satisfies `check`."""
    end = time.monotonic() + seconds
    while True:
        view = port.refresh(session)
        if view.get("mode") == "view" and check(view):
            return view
        assert time.monotonic() < end, f"Never reached: {json.dumps(view, ensure_ascii=False)[:1500]}"
        time.sleep(0.05)


def do(port, session, view, title, item=None, **values):
    return port.act(session, action(view, title, item), **values)


def stay(port, command, preferences=None, arguments=None):
    """Opens a command without a view and leaves its session open, unlike `Port.open`."""
    spec = next(c for c in port.manifest["commands"] if c["name"] == command)
    usual = {p["name"]: p["default"] for p in [*port.manifest.get("preferences", []), *spec.get("preferences", [])] if "default" in p}
    session = f"stay-{time.monotonic_ns()}"
    reply = port.request("session.open", sessionId=session, commandName=command, argumentValues=arguments or {},
                         preferences={**usual, **(preferences or {})}, launchContext={})
    return session, reply


def private(port, *views, secret=KEY):
    """The secret is in no view and in no file."""
    for view in views:
        assert secret not in json.dumps(view), "secret in a view"
    for path in port.data.rglob("*"):
        if path.is_file():
            assert secret.encode() not in path.read_bytes(), path


def replies(*answers):
    """Gives one answer after the other, the last one again and again. Keeps the requests."""
    seen = []

    def routes(method, url, query, headers, body):
        seen.append({"method": method, "url": url, "query": query, "headers": headers, "body": body})
        return answers[min(len(seen), len(answers)) - 1]
    return routes, seen


def chat(text, finish="stop", **more):
    """An answer of a chat completions service."""
    return 200, {"choices": [{"message": {"content": text}, "finish_reason": finish}], **more}


def stream(*parts, finish="stop", **more):
    """The same, piece by piece."""
    events = [{"choices": [{"delta": {"content": part}, "finish_reason": None}]} for part in parts]
    events.append({"choices": [{"delta": {}, "finish_reason": finish}], **more})
    text = "".join(f"data: {json.dumps(event)}\n\n" for event in events) + "data: [DONE]\n\n"
    return 200, text, {"Content-Type": "text/event-stream"}


def yes(_):
    return {"response": 1}


def test_every_extension_ends_at_once(data):
    """Nothing may hold the connection to Tezbar open: the runner would wait two seconds for it."""
    for path in sorted(LANE.glob("*/extension.json")):
        with port_of(path.parent.name, data / path.parent.name) as port:
            assert port.request("shutdown") is not None
            since = time.monotonic()
            assert port.pipe.wait(timeout=10) == 0
            took = time.monotonic() - since
            port.request = lambda *_, **__: None  # `Port` would ask again
        assert took < 1.5, f"{path.parent.name} took {took:.1f} s to end"


# ---- Every command that needs a key says so and sends nothing

REWRITING = ["summarize", "grammar", "shorter", "longer", "improve", "casual", "synonyms", "professional", "custom", "translate", "taskBreakdown"]


def test_missing_keys_are_explained_before_any_request(data):
    views = {"groq": ["aiChat", "ask", "coding", *REWRITING], "tl-dr-ai-summary-tool": ["index"], "read-ai": ["read-selected-text-script"]}
    silent = {"elevenlabs-tts": ["speak-selected", "speak-copied"], "openai-speak": ["index"],
              "read-ai": ["read-selected-text-audio-only", "read-clipboard-image"]}
    routes, seen = replies(DOWN)
    with web(routes) as (origin, _):
        for slug, commands in views.items():
            with port_of(slug, data / slug, origin, settings=True, select="text") as port:
                for command in commands:
                    session, view = port.open(command)
                    assert "settings" in markdown(view) and buttons(view)[0] == "Open Settings", view
                    do(port, session, view, "Open Settings")
                assert len(calls(port, "settings")) == len(commands) and not calls(port, "select")
        for slug, commands in silent.items():
            with port_of(slug, data / slug, origin, select="text", read="text") as port:
                for command in commands:
                    port.open(command, error="in the extension settings")
        with port_of("groq", data / "odd", origin) as port:
            _, view = port.open("summarize", preferences={"apikey": "ключ"})
            assert "characters it cannot have" in markdown(view)
    assert seen == []


# ---- Groq

GROQ = {"apikey": KEY}
USAGE = {"usage": {"prompt_tokens": 1000, "completion_tokens": 500}}


def test_groq_works_on_the_selected_text(data):
    """Every command with its own prompt, whether the answer is streamed or not."""
    routes, seen = replies(stream("<think>hm</think>При", "вет 👋", x_groq=USAGE))
    with web(routes) as (origin, _), port_of("groq", data, origin, select=" Hello *you* ", copy=True, paste=True) as port:
        prompts = {c["name"]: c["preferences"][0]["default"] for c in port.manifest["commands"] if c.get("preferences")}
        for command in REWRITING:
            session, _ = port.open(command, preferences=GROQ)
            view = until(port, session)
            assert markdown(view) == "Привет 👋", view
            sent = seen[-1]
            assert (sent["url"], sent["headers"]["authorization"]) == ("api.groq.com/openai/v1/chat/completions", f"Bearer {KEY}")
            assert sent["body"]["messages"] == [{"role": "system", "content": prompts[command].strip()},
                                                {"role": "user", "content": "selected_text:\n Hello *you* "}], command
            assert (sent["body"]["model"], sent["body"]["stream"]) == ("openai/gpt-oss-120b", True)
            facts = labels(view["root"])
            assert (facts["Model"], facts["Question Tokens"], facts["Cost"]) == ("GPT OSS 120B", "1000", "$0.000685")
            private(port, view)
        do(port, session, view, "Copy Answer")
        assert "Pasted" in notice(do(port, session, view, "Paste Answer"))
        assert calls(port, "copy") == calls(port, "paste") == [{"text": "Привет 👋"}]
    assert len(seen) == len(REWRITING)


def test_groq_answers_again_with_other_settings(data):
    routes, seen = replies(chat("One"), chat("Two"), chat("Three", finish="length"))
    with web(routes) as (origin, _), port_of("groq", data, origin, select="x") as port:
        session, _ = port.open("improve", preferences={**GROQ, "enableStreaming": False, "showMetadata": False, "model_improve": "qwen/qwen3.6-27b"})
        view = until(port, session)
        assert markdown(view) == "One" and labels(view["root"]) == {}
        models = do(port, session, view, "Answer With Another Model")
        # The saved model ended in September 2026.
        assert "Current" in texts(row(models, "Qwen 3.8 27B")) and len(items(models)) == 3
        # The list stays while nothing was chosen.
        assert port.refresh(session)["mode"] == "unchanged"
        view = port.act(session, models["root"]["props"]["backActionId"])
        assert markdown(view) == "One"
        models = do(port, session, view, "Answer With Another Model")
        do(port, session, models, "Answer With This Model", row(models, "GPT OSS 20B"))
        view = until(port, session)
        assert markdown(view) == "Two"
        heat = do(port, session, view, "Change Temperature")
        assert texts(row(heat, "0.8")) == ["Current"]
        do(port, session, heat, "Answer With This Temperature", row(heat, "0.2"))
        view = until(port, session)
        assert markdown(view).startswith("Three") and "cut off" in markdown(view)
    assert [(s["body"]["model"], s["body"]["temperature"], s["body"]["stream"]) for s in seen] == [
        ("qwen/qwen3.8-27b", 0.8, False), ("openai/gpt-oss-20b", 0.8, False), ("openai/gpt-oss-20b", 0.2, False)]


def test_groq_failures_are_readable_and_end(data):
    bad = [((401, {"error": {"message": f"Invalid API Key {KEY}"}}), "rejected the API key"), (DOWN, "HTTP 500"), ((429, "slow"), "limiting"),
           ((404, {"error": {"code": "model_not_found"}}), "no longer offers"), ((200, "<html>"), "could not read"), (chat(""), "empty answer"),
           ((400, {"error": {"message": f"Bad {KEY}"}}), "Bad [hidden]"),
           ((200, 'data: {"choices":[{"delta":{"content":"Half"}}]}\n\n', {"Content-Type": "text/event-stream"}), "before the answer was complete")]
    routes, seen = replies(*[answer for answer, _ in bad], chat("Fine"))
    with web(routes) as (origin, _), port_of("groq", data, origin, select="x", settings=True) as port:
        session, _ = port.open("summarize", preferences=GROQ)
        for i, (_, words) in enumerate(bad):
            view = until(port, session)
            assert words in plain(markdown(view)), markdown(view)
            assert buttons(view)[0] == ("Open Settings" if i == 0 else "Try Again")
            private(port, view)
            do(port, session, view, "Try Again")
        assert "Half" in markdown(view)
        assert markdown(until(port, session)) == "Fine"
    assert len(seen) == len(bad) + 1


def test_groq_without_a_selection(data):
    routes, seen = replies(chat("ok"))
    clip = {"text": ""}
    with web(routes) as (origin, _), port_of("groq", data, origin, select=NOTHING, read=lambda _: clip["text"]) as port:
        session, view = port.open("translate", preferences=GROQ)
        assert "no text to work with" in markdown(view)
        assert "no text on the clipboard" in markdown(do(port, session, view, "Use Clipboard Text"))
        clip["text"] = "Чай"
        do(port, session, view, "Use Clipboard Text")
        assert markdown(until(port, session)) == "ok"
    assert [s["body"]["messages"][1]["content"] for s in seen] == ["selected_text:\nЧай"]


def test_groq_questions_know_the_selected_text(data):
    routes, seen = replies(chat("A"), chat("B"), chat("C"))
    with web(routes) as (origin, _), port_of("groq", data, origin, select="fn main() {}") as port:
        session, view = port.open("ask", preferences=GROQ, arguments={"query": "Что это?"})
        assert field(view, "question")["defaultValue"] == "Что это?" and field(view, "use_selected_text")["defaultValue"] is True
        do(port, session, view, "Ask Groq", question=" ", use_selected_text=False, error="Type a question")
        do(port, session, view, "Ask Groq", question="Что это?", use_selected_text=False, selectedModel="qwen/qwen3.8-27b")
        view = until(port, session)
        assert markdown(view) == "A"
        form = do(port, session, view, "Edit Question")
        assert (field(form, "question")["defaultValue"], field(form, "selectedModel")["defaultValue"]) == ("Что это?", "qwen/qwen3.8-27b")
        do(port, session, form, "Ask Groq", question="And now?", use_selected_text=True, selectedModel="qwen/qwen3.8-27b")
        assert markdown(until(port, session)) == "B"
        session, view = port.open("coding", preferences=GROQ)
        # Its default model no longer exists.
        assert field(view, "selectedModel")["defaultValue"] == "openai/gpt-oss-120b"
        do(port, session, view, "Ask Groq", question="", use_selected_text=True, selectedModel="openai/gpt-oss-120b")
        assert markdown(until(port, session)) == "C"
    said = [s["body"]["messages"][1]["content"] for s in seen]
    assert said[:2] == ["Что это?", "And now?\n\nselected_text:\nfn main() {}"]
    assert said[2].startswith("Explain the following code") and said[2].endswith("fn main() {}")


def test_groq_stops_when_asked(data):
    hold = Event()

    def routes(*_):
        hold.wait(20)
        return chat("late")
    with web(routes) as (origin, _), port_of("groq", data, origin, select="x") as port:
        session, _ = port.open("summarize", preferences=GROQ)
        view = until(port, session, lambda v: not finished(v))
        view = do(port, session, view, "Stop")
        assert finished(view) and "Stopped" in markdown(view) and buttons(view)[0] == "Try Again"
        hold.set()


def test_groq_keeps_conversations(data):
    routes, seen = replies(stream("Hello"), DOWN, chat("Fixed"), chat("Other"))
    prefs = {**GROQ, "model_chat": "openai/gpt-oss-20b"}
    with web(routes) as (origin, _):
        with port_of("groq", data, origin, copy=True, confirm=yes) as port:
            session, view = port.open("aiChat", preferences=prefs)
            assert blank(view)[0] == "Ask Groq something"
            view = port.search(session, "Привет 👋")
            do(port, session, view, "Send Message")
            view = until(port, session)
            assert beside(view, "Привет 👋") == ("> Привет 👋\n\nHello", {"Model": "GPT OSS 20B"})
            assert len(texts(row(view, "Привет 👋"))) == 1, "the time of the message"
            # The same text is still in the search bar and is not sent again.
            form = do(port, session, view, "Send Message")
            assert field(form, "message-1")
            view = port.act(session, form["root"]["props"]["backActionId"])
            assert titles(view) == ["Привет 👋"]
            form = do(port, session, view, "Write a Longer Message")
            do(port, session, form, "Send Message", **{"message-2": "Line 1\nLine 2"})
            view = until(port, session)
            assert titles(view) == ["Line 1 Line 2", "Привет 👋"] and "HTTP 500" in beside(view, "Line 1 Line 2")[0]
            do(port, session, view, "Ask Again", row(view, "Line 1 Line 2"))
            view = until(port, session)
            assert "Fixed" in beside(view, "Line 1 Line 2")[0] and len(items(view)) == 2
            do(port, session, view, "Copy Answer", row(view, "Line 1 Line 2"))
            assert calls(port, "copy") == [{"text": "Fixed"}]
            form = do(port, session, view, "Create Chat")
            do(port, session, form, "Create Chat", chatName=" ", error="Type a name")
            view = do(port, session, form, "Create Chat", chatName="Работа")
            assert blank(view)[0] == "Ask Groq something"
            view = port.search(session, "New one")
            do(port, session, view, "Send Message")
            view = until(port, session)
            assert titles(view) == ["New one"]
            private(port, view)
        # Everything is still there, and the last conversation opens.
        with port_of("groq", data, origin, confirm=yes) as port:
            session, view = port.open("aiChat", preferences=prefs)
            chats = [n["props"]["title"] for n in nodes(view["root"]["props"]["searchBarAccessory"]) if n["type"] == "List.Dropdown.Item"]
            assert titles(view) == ["New one"] and chats == ["Работа", "Привет 👋"], (titles(view), chats)
            view = do(port, session, view, "Next Chat")
            assert len(items(view)) == 2
            do(port, session, view, "Next Chat", error="last chat")
            view = do(port, session, view, "Delete Message", row(view, "Line 1 Line 2"))
            assert titles(view) == ["Привет 👋"] and "deleted" in notice(view)
            view = do(port, session, view, "Delete Conversation")
            assert titles(view) == ["New one"] and len(calls(port, "confirm")) == 2
    assert [m["content"] for m in seen[2]["body"]["messages"][1:]] == ["Привет 👋", "Hello", "Line 1\nLine 2"]
    assert len(seen[3]["body"]["messages"]) == 2 and seen[0]["body"]["model"] == "openai/gpt-oss-20b"


def test_groq_deletes_nothing_without_a_yes(data):
    routes, _ = replies(chat("Hello"))
    with web(routes) as (origin, _), port_of("groq", data, origin, confirm={"response": 0}) as port:
        session, view = port.open("aiChat", preferences=GROQ)
        view = port.search(session, "Hi")
        do(port, session, view, "Send Message")
        view = until(port, session)
        for title in ("Delete Message", "Delete Conversation"):
            assert do(port, session, view, title)["mode"] == "unchanged"
        assert titles(port.refresh(session)) == ["Hi"]


# ---- Reading aloud. The test builds write down what they would play.

ELEVEN = {"elevenLabsApiKey": KEY}
OPENAI = {"apiKey": KEY, "defaultVoice": "nova"}
AUDIO = {"Content-Type": "audio/pcm"}


def samples(seconds):
    return bytes(int(24_000 * seconds) * 2)


def sound(seconds):
    file = io.BytesIO()
    with wave.open(file, "wb") as out:
        out.setparams((1, 2, 24_000, 0, "NONE", ""))
        out.writeframes(samples(seconds))
    return file.getvalue()


class Speaker:
    def __init__(self, data):
        self.path = Path(data) / "sounds.txt"
        self.env = {"TEZBAR_PORT_SOUNDS": str(self.path)}
        self.effects = {"retain": {"retained": True}, "release": True, "notify": True}

    def heard(self):
        return self.path.read_text(encoding="utf-8").split("\n")[:-1] if self.path.exists() else []


def test_elevenlabs_reads_and_stops(data):
    routes, seen = replies((200, samples(3), AUDIO))
    speaker = Speaker(data)
    with web(routes) as (origin, _), port_of("elevenlabs-tts", data, origin, speaker.env, select="Привет, мир 👋", read="Copied text", **speaker.effects) as port:
        _, reply = port.open("speak-selected", preferences={**ELEVEN, "playbackSpeed": "1.50", "stability": "0.3"})
        assert reply["message"] == "Reading 3 words: Привет, мир 👋" and calls(port, "retain")
        _, reply = port.open("speak-selected", preferences=ELEVEN)
        assert reply["message"] == "Stopped reading" and len(seen) == 1
        assert port.open("stop-speaking")[1]["message"] == "Nothing is being read"
        port.open("speak-copied", preferences=ELEVEN)
        assert port.open("stop-speaking")[1]["message"] == "Stopped reading"
        assert len(calls(port, "retain")) == len(calls(port, "release")) == 2
        private(port, reply)
    assert (seen[0]["url"], seen[0]["query"]) == ("api.elevenlabs.io/v1/text-to-speech/nPczCjzI2devNBz1zQrb", {"output_format": ["pcm_24000"]})
    assert seen[0]["headers"]["xi-api-key"] == KEY and seen[1]["body"]["text"] == "Copied text"
    assert seen[0]["body"]["voice_settings"] == {"stability": 0.3, "similarity_boost": 0.75, "speed": 1.2}
    heard = speaker.heard()
    # 1.2 of the speed comes from the service, the rest is done here: 3 s / 1.25.
    assert 2300 < int(heard[0].split()[1]) < 2500 and heard[1:] == ["stop", "play 3000", "stop"], heard


def test_elevenlabs_failures_are_told(data):
    bad = [((401, {"detail": {"status": "invalid_api_key"}}), "rejected the API key"), ((401, {"detail": {"status": "quota_exceeded"}}), "no characters left"),
           (DOWN, "HTTP 500"), ((429, "x"), "busy"), ((200, {"no": "sound"}), "sent no speech")]
    routes, _ = replies(*[answer for answer, _ in bad], (200, samples(3), AUDIO))
    speaker = Speaker(data)
    with web(routes) as (origin, _), port_of("elevenlabs-tts", data, origin, speaker.env, select="Text", read="", **speaker.effects) as port:
        for _, words in bad:
            port.open("speak-selected", preferences=ELEVEN, error=words)
        port.open("speak-copied", preferences=ELEVEN, error="no text on the clipboard")
        port.open("speak-selected", preferences={**ELEVEN, "stability": "7"}, error="Stability")
        assert speaker.heard() == []
        assert "Reading" in port.open("speak-selected", preferences=ELEVEN)[1]["message"]


def test_a_long_text_is_read_in_pieces(data):
    """The second piece fails after the command is over, so a notification tells."""
    routes, seen = replies((200, samples(0.6), AUDIO), (200, samples(0.6), AUDIO), DOWN)
    speaker = Speaker(data)
    text = "This sentence is here to be read aloud. " * 40
    with web(routes) as (origin, _), port_of("elevenlabs-tts", data, origin, speaker.env, select=text, **speaker.effects) as port:
        session, _ = stay(port, "speak-selected", {**ELEVEN, "voiceId": "abc"})
        end = time.monotonic() + 15
        while not calls(port, "release"):
            assert time.monotonic() < end, port.calls
            port.refresh(session)
            time.sleep(0.05)
        assert "HTTP 500" in calls(port, "notify")[0]["body"]
    assert "".join(s["body"]["text"] for s in seen[:2]).replace(" ", "") in text.replace(" ", "")
    assert speaker.heard() == ["play 600", "play 600", "stop"]


def test_openai_speaks_and_takes_the_next_model(data):
    gone = (404, {"error": {"code": "model_not_found", "message": "gone"}})
    spoken = chat(None)
    spoken[1]["choices"][0]["message"]["audio"] = {"data": base64.b64encode(sound(3)).decode()}
    routes, seen = replies((200, sound(3)), gone, spoken)
    speaker, chosen = Speaker(data), {"text": "Привет"}
    with web(routes) as (origin, _), port_of("openai-speak", data, origin, speaker.env, select=lambda _: chosen["text"], **speaker.effects) as port:
        assert "Reading aloud" in port.open("index", preferences=OPENAI)[1]["message"]
        assert port.open("index", preferences=OPENAI)[1]["message"] == "Stopped"
        chosen["text"] = "Another text"
        assert "Reading aloud" in port.open("index", preferences=OPENAI)[1]["message"]
        chosen["text"] = NOTHING
        assert port.open("index", preferences=OPENAI)[1]["message"] == "Stopped"
        port.open("index", preferences=OPENAI, error="No text is selected")
        private(port)
    assert (seen[0]["url"], seen[0]["headers"]["authorization"]) == ("api.openai.com/v1/audio/speech", f"Bearer {KEY}")
    assert seen[0]["body"] == {"model": "tts-1", "voice": "nova", "input": "Привет", "speed": 1.0, "response_format": "wav"}
    assert seen[2]["url"] == "api.openai.com/v1/chat/completions"
    assert (seen[2]["body"]["model"], seen[2]["body"]["audio"]["voice"], seen[2]["body"]["messages"][1]["content"]) == ("gpt-audio-1.5", "coral", "Another text")
    assert speaker.heard() == ["play 3000", "stop", "play 3000", "stop"]


def test_openai_speech_failures_are_told(data):
    bad = [((401, {"error": {"message": KEY}}), "rejected the API key"), ((429, {"error": {"code": "insufficient_quota"}}), "no credit left"),
           (DOWN, "HTTP 500"), ((200, "not a sound"), "no speech Tezbar could play")]
    routes, _ = replies(*[answer for answer, _ in bad], (200, sound(3)))
    speaker = Speaker(data)
    with web(routes) as (origin, _), port_of("openai-speak", data, origin, speaker.env, select="Text", **speaker.effects) as port:
        for _, words in bad:
            port.open("index", preferences=OPENAI, error=words)
        assert "Reading aloud" in port.open("index", preferences=OPENAI)[1]["message"]


# ---- Read AI

def speech_and_script(words="The script. It is short.", **failing):
    """OpenAI for Read AI: a script first, then its voice."""
    seen = []

    def routes(method, url, query, headers, body):
        seen.append((url, body))
        kind = "voice" if url.endswith("/audio/speech") else "script" if url.startswith("api.openai.com") else "page"
        if failing.get(kind):
            return failing[kind].pop(0)
        return {"voice": (200, sound(3)), "script": chat(words), "page": (200, b"", {"Content-Type": "image/webp"})}[kind]
    return routes, seen


def test_read_ai_writes_a_script_and_reads_it(data):
    routes, seen = speech_and_script()
    speaker = Speaker(data)
    prefs = {"apiKey": KEY, "readingStyle": "news", "outputLanguage": "Kazakh", "defaultVoice": "echo", "speed": "1.5"}
    with web(routes) as (origin, _), port_of("read-ai", data, origin, speaker.env, select="Новости", copy=True, **speaker.effects) as port:
        session, view = port.open("read-selected-text-script", preferences=prefs)
        view = until(port, session, lambda v: "Subtitles" in labels(v["root"]))
        assert plain(markdown(view)).strip() == "The script. It is short."
        assert labels(view["root"]) == {"Now Reading": "Part 1 of 1", "Subtitles": "The script. It is short."}
        do(port, session, view, "Copy Script")
        assert calls(port, "copy") == [{"text": "The script. It is short."}]
        view = do(port, session, view, "Stop Reading")
        assert labels(view["root"]) == {} and speaker.heard()[-1] == "stop"
        view = do(port, session, view, "Read Again")
        assert "Now Reading" in labels(view["root"])
        # The sound is asked for in the background; a window closed sooner would never ask.
        until(port, session, lambda v: len(seen) == 3)
        # Closing the window ends the reading.
        port.dispose(session)
        assert speaker.heard()[-1] == "stop"
        session, _ = port.open("read-selected-text-script", preferences={**prefs, "subtitlesToggle": False, "directRead": True})
        view = until(port, session, lambda v: "Now Reading" in labels(v["root"]))
        assert "Subtitles" not in labels(view["root"]) and "Новости" in markdown(view)
        port.dispose(session)
        private(port, view)
    asked = seen[0][1]
    assert asked["model"] == "gpt-6.1-terra" and "in Kazakh" in asked["messages"][0]["content"] and asked["messages"][1]["content"] == "Новости"
    assert "temperature" not in asked and (seen[1][1]["speed"], seen[1][1]["voice"]) == (1.5, "echo")
    assert [url for url, _ in seen[3:]] == ["api.openai.com/v1/audio/speech"]


def test_read_ai_failures_leave_a_way_on(data):
    routes, _ = speech_and_script("Words.", script=[(401, "x"), DOWN], voice=[DOWN])
    speaker = Speaker(data)
    with web(routes) as (origin, _), port_of("read-ai", data, origin, speaker.env, select="Text", settings=True, **speaker.effects) as port:
        session, _ = port.open("read-selected-text-script", preferences={"apiKey": KEY})
        view = until(port, session)
        assert "rejected the API key" in markdown(view) and buttons(view)[0] == "Open Settings"
        do(port, session, view, "Try Again")
        view = until(port, session)
        assert "HTTP 500" in markdown(view)
        do(port, session, view, "Try Again")
        # The script is worth showing even when its voice fails.
        view = until(port, session, lambda v: "Not Read Aloud" in labels(v["root"]) and "could not be read aloud" in markdown(v))
        assert markdown(view).startswith("Words") and "HTTP 500" in labels(view["root"])["Not Read Aloud"]
        view = do(port, session, view, "Read Again")
        assert "Now Reading" in labels(view["root"]), view
    assert speaker.heard()[0] == "play 3000"


def test_read_ai_in_the_background(data):
    routes, seen = speech_and_script("A cat.")
    speaker = Speaker(data)
    clip = {"text": "", "image": {"data": "aGk=", "mimeType": "image/png", "width": 1, "height": 1}}
    with web(routes) as (origin, _), port_of("read-ai", data, origin, speaker.env, select="Text", read=lambda p: clip[p["format"]], **speaker.effects) as port:
        assert "Reading aloud" in port.open("read-selected-text-audio-only", preferences={"apiKey": KEY})[1]["message"]
        assert port.open("read-selected-text-audio-only", preferences={"apiKey": KEY})[1]["message"] == "Stopped"
        assert "Reading aloud" in port.open("read-clipboard-image", preferences={"apiKey": KEY})[1]["message"]
        assert port.open("read-clipboard-image", preferences={"apiKey": KEY})[1]["message"] == "Stopped"
        clip["text"] = "https://pictures.example/cat"
        assert "Reading aloud" in port.open("read-clipboard-image", preferences={"apiKey": KEY})[1]["message"]
        clip["text"] = "only words"
        assert port.open("read-clipboard-image", preferences={"apiKey": KEY})[1]["message"] == "Stopped"
        port.open("read-clipboard-image", preferences={"apiKey": KEY}, error="Copy a picture")
        clip["text"] = "file:///etc/passwd"
        port.open("read-clipboard-image", preferences={"apiKey": KEY}, error="Copy a picture")
    pictures = [body["messages"][1]["content"][1]["image_url"]["url"] for url, body in seen if body and body.get("model") == "gpt-6-luna"]
    assert pictures == ["data:image/png;base64,aGk=", "https://pictures.example/cat"]


def test_commands_without_a_view_act_only_once(data):
    prefs = {"elevenlabs-tts": ELEVEN, "openai-speak": OPENAI, "read-ai": {"apiKey": KEY}}
    tried = set()
    for slug, keys in prefs.items():
        speaker = Speaker(data / slug)
        routes, seen = speech_and_script()

        def both(method, url, query, headers, body):
            answer = routes(method, url, query, headers, body)
            return (200, samples(3), AUDIO) if "elevenlabs" in url else answer
        with web(both) as (origin, _), port_of(slug, data / slug, origin, speaker.env, select="a b", read="https://a.example/x.png", **speaker.effects) as port:
            for command in [c["name"] for c in port.manifest["commands"] if c["mode"] == "no-view"]:
                session, _ = stay(port, command, keys)
                before = len(port.calls), len(seen)
                assert port.refresh(session)["mode"] == "unchanged"
                port.dispose(session)
                assert (len(port.calls), len(seen)) == before, command
                tried.add(command)
    manifests = [json.loads(path.read_text(encoding="utf-8")) for path in LANE.glob("*/extension.json")]
    assert tried == {c["name"] for m in manifests for c in m["commands"] if c["mode"] == "no-view"} - {"open-webchat"}


# ---- TL;DR

ZHIPU = {"zhipuApiKey": "id.TEST-KEY-0123456789"}
PAGE = "<html><head><title>Чай</title></head><body><nav>Menu</nav><p>Tea is <b>good</b>.</p></body></html>"


def article_server(*answers):
    seen, left = [], list(answers)

    def routes(method, url, query, headers, body):
        if url.startswith("open.bigmodel.cn"):
            seen.append((url, headers, body))
            return left.pop(0) if len(left) > 1 else left[0]
        return {"news.example/post": (200, PAGE, {"Content-Type": "text/html; charset=utf-8"}), "news.example/closed": (403, "no"),
                "news.example/file": (200, b"%PDF", {"Content-Type": "application/pdf"})}.get(url, (404, "x"))
    return routes, seen


def ask(port, session, text, title):
    view = port.search(session, text)
    do(port, session, view, title)
    return until(port, session)


def test_tldr_sums_up_and_discusses_an_article(data):
    routes, seen = article_server(stream("Title: Tea\n\n", "Summary: It is good."), chat("Да"))
    with web(routes) as (origin, _), port_of("tl-dr-ai-summary-tool", data, origin, copy=True, open=True) as port:
        session, view = port.open("index", preferences=ZHIPU)
        assert blank(view)[0] == "Paste the link of an article"
        do(port, session, view, "Get Summary", error="Paste the link")
        view = port.search(session, "What about tea?")
        do(port, session, view, "Get Summary", error="Paste the link of an article first")
        view = ask(port, session, "https://news.example/post", "Get Summary")
        assert titles(view) == ["Tea"] and "It is good" in beside(view, "Tea")[0]
        view = ask(port, session, "Is it good?", "Ask About the Article")
        assert titles(view) == ["Is it good?", "Tea"] and beside(view, "Is it good?")[0] == "Да"
        do(port, session, view, "Copy Answer", row(view, "Is it good?"))
        do(port, session, view, "Open Article", row(view, "Tea"))
        assert calls(port, "copy") == [{"text": "Да"}] and calls(port, "open")[0]["target"] == "https://news.example/post"
        private(port, view, secret=ZHIPU["zhipuApiKey"])
    url, headers, body = seen[0]
    assert (url, headers["authorization"]) == ("open.bigmodel.cn/api/paas/v4/chat/completions", f"Bearer {ZHIPU['zhipuApiKey']}")
    assert (body["model"], body["messages"][1]["content"]) == ("glm-4.7-flash", "Чай\n\nTea is good.")
    assert [m["role"] for m in seen[1][2]["messages"]] == ["system", "user", "assistant", "user"]


def test_tldr_failures_are_readable_and_end(data):
    routes, _ = article_server((401, {"error": {"code": "1000", "message": "no"}}), DOWN, (429, {"error": {"code": "1113"}}), chat("Title: T\n\nSummary: Fine"))
    with web(routes) as (origin, _), port_of("tl-dr-ai-summary-tool", data, origin, settings=True) as port:
        session, _ = port.open("index", preferences=ZHIPU)
        for link, words in {"https://news.example/closed": "does not let Tezbar", "https://news.example/file": "does not lead to a web page", "https://news.example/none": "no page"}.items():
            view = ask(port, session, link, "Get Summary")
            assert words in plain(beside(view, link)[0]), view
        link = "https://news.example/post"
        view = ask(port, session, link, "Get Summary")
        assert "rejected the API key" in beside(view, "Чай")[0] and buttons(view, row(view, "Чай"))[0] == "Open Settings"
        for words in ("HTTP 500", "no credit left"):
            do(port, session, view, "Try Again", row(view, "Чай"))
            view = until(port, session)
            assert words in beside(view, "Чай")[0]
        do(port, session, view, "Try Again", row(view, "Чай"))
        assert "Fine" in beside(until(port, session), "T")[0]


# ---- ChatGPT Search

def test_chatgpt_search_opens_a_question(data):
    with port_of("chatgpt-search", data, open=True) as port:
        session, reply = stay(port, "chatgpt-search", {"isTemporaryChat": True}, {"query": "чай & кофе?"})
        assert "Opened" in json.dumps(reply)
        target = urlsplit(calls(port, "open")[0]["target"])
        assert target.netloc == "chatgpt.com"
        assert parse_qs(target.query) == {"q": ["чай & кофе?"], "temporary-chat": ["true"], "ref": ["raycast-chatgpt-search"]}
        assert port.refresh(session)["mode"] == "unchanged"
        port.open("chatgpt-search", arguments={"query": " "}, error="Type what you want")
        assert len(calls(port, "open")) == 1


# ---- Parse

WORDS = "Один два три. " + " ".join(f"word{n}" for n in range(4, 13))


def test_parse_shows_one_word_after_the_other(data):
    clip = {"text": WORDS}
    with port_of("parse", data, read=lambda _: clip["text"], copy=True, open=True) as port:
        session, view = port.open("index", preferences={"wpm": "700"})
        title = titles(view)[0]
        assert "1 of 12 words · 700 words per minute" in beside(view, title)[0]
        assert port.manifest["commands"][0]["refreshMs"] == 1000
        view = until(port, session, lambda v: "finished" in beside(v, title)[0])
        assert "12 of 12 words" in beside(view, title)[0]
        view = do(port, session, view, "Play")
        assert "1 of 12" in beside(view, title)[0] and "paused" not in beside(view, title)[0]
        view = do(port, session, view, "Pause")
        assert "paused" in beside(view, title)[0]
        view = do(port, session, view, "Increase Speed")
        assert "800 words" in notice(view)
        do(port, session, view, "Copy Text")
        assert calls(port, "copy") == [{"text": WORDS}]
        # A new text starts by itself.
        clip["text"] = "👋 " + " ".join(["слово"] * 11)
        view = until(port, session, lambda v: len(items(v)) == 2)
        assert titles(view)[1] == title and "1 of 12" in beside(view, titles(view)[0])[0]
        view = do(port, session, view, "Delete From This List", items(view)[0])
        assert titles(view) == [title]
        assert WORDS.encode() not in b"".join(p.read_bytes() for p in port.data.rglob("*") if p.is_file())
    clip["text"] = RuntimeError("a picture")
    with port_of("parse", data, read=lambda _: clip["text"]) as port:
        session, view = port.open("index", preferences={"wpm": "300"})
        assert blank(view)[0] == "Nothing to read"
        assert next(n["props"]["value"] for n in nodes(view["root"]["props"]["searchBarAccessory"]) if n["type"] == "List.Dropdown") == "800", "the speed is remembered"
        clip["text"] = "too short"
        time.sleep(1)
        assert port.refresh(session)["mode"] == "unchanged"


# ---- Notes in Google Docs. Needs encryption for the current user.

CLIENT = "12-ab.apps.googleusercontent.com"
NOTES = {"googleClientId": CLIENT}
SECRETS = ("google-client-secret", "refresh-one", "access-1", "access-2")


class Google:
    """Google's sign-in, Drive and Docs."""

    def __init__(self):
        self.files, self.notes, self.grants, self.challenge, self.fail, self.withdrawn = {}, [], 0, None, None, False

    def routes(self, method, host, path, query, headers, body):
        given = {k.lower(): v for k, v in headers.items()}
        if host == "oauth2.googleapis.com":
            form = {k: v[0] for k, v in parse_qs(body.decode()).items()}
            if path == "/revoke":
                return 200, {}
            assert (form["client_id"], form["client_secret"]) == (CLIENT, "google-client-secret")
            answer = {"expires_in": 3600, "scope": "https://www.googleapis.com/auth/drive.file"}
            if form["grant_type"] == "authorization_code":
                digest = hashlib.sha256(form["code_verifier"].encode()).digest()
                assert base64.urlsafe_b64encode(digest).decode().rstrip("=") == self.challenge
                answer["refresh_token"] = "refresh-one"
            elif self.withdrawn:
                return 400, {"error": "invalid_grant"}
            self.grants += 1
            return 200, {**answer, "access_token": f"access-{self.grants}"}
        if given["authorization"] != f"Bearer access-{self.grants}" or self.withdrawn:
            return 401, {"error": {"message": "expired"}}
        if self.fail:
            return self.fail
        if (method, host, path) == ("GET", "www.googleapis.com", "/drive/v3/files"):
            return 200, {"files": [{"id": i, "name": f["name"], "modifiedTime": "2026-12-01T10:00:00Z"} for i, f in reversed(self.files.items())]}
        if (host, path) == ("docs.googleapis.com", "/v1/documents"):
            key = f"doc-{len(self.files) + 1}"
            self.files[key] = {"name": json.loads(body)["title"], "trashed": False}
            return 200, {"documentId": key}
        key = path.split("/")[-1].removesuffix(":batchUpdate")
        if key not in self.files:
            return 404, {"error": {"message": "not found"}}
        if method == "GET":
            return 200, {"id": key, "trashed": self.files[key]["trashed"]}
        self.notes.append((key, json.loads(body)["requests"][0]["insertText"]["text"]))
        return 200, {}

    def sign_in(self, port, session, view):
        """Plays the browser. Returns the first screen after the sign-in."""
        do(port, session, view, "Sign In with Google", clientSecret="google-client-secret")
        target = urlsplit(calls(port, "open")[-1]["target"])
        assert target.netloc == "accounts.google.com"
        asked = {k: v[0] for k, v in parse_qs(target.query).items()}
        assert asked["scope"] == "https://www.googleapis.com/auth/drive.file"
        self.challenge = asked["code_challenge"]
        try:
            urlopen(f"{asked['redirect_uri']}?state=wrong&code=x", timeout=10)
            raise AssertionError("an answer with another state was taken")
        except HTTPError as error:
            assert error.code == 404
        assert "Tezbar" in urlopen(f"{asked['redirect_uri']}?state={asked['state']}&code=4%2Fcode", timeout=10).read().decode()
        return until(port, session, lambda v: v["root"]["type"] == "Form")


def about(view):
    return next(n["props"]["text"] for n in nodes(view["root"]) if n["type"] == "Form.Description")


def test_notes_explain_the_setup(data):
    with port_of("note-in-google-doc", data, open=True, settings=True) as port:
        session, view = port.open("index")
        assert "Desktop app" in markdown(view) and "Google Docs API" in markdown(view)
        do(port, session, view, "Open Settings")
        do(port, session, view, "Open Google Cloud")
        assert calls(port, "settings") and "console.cloud.google.com" in calls(port, "open")[0]["target"]
        assert "googleusercontent.com" in markdown(port.open("index", preferences={"googleClientId": "x"})[1])


def test_notes_go_into_a_document(data):
    google = Google()
    with harness.web(google.routes) as (origin, _), port_of("note-in-google-doc", data, origin, open=True, blur=True, confirm=yes) as port:
        session, view = port.open("index", preferences=NOTES)
        view = google.sign_in(port, session, view)
        assert "new document: Tezbar Notes" in about(view) and google.files == {}, "opening creates nothing"
        do(port, session, view, "Send Note", noteContent0="  ", error="Write a note first")
        view = do(port, session, view, "Send Note", noteContent0="Купить чай 👋\nи кофе")
        assert "Added to Tezbar Notes" in notice(view) and field(view, "noteContent1")["defaultValue"] == ""
        key, text = google.notes[0]
        assert key == "doc-1" and text.endswith("\nКупить чай 👋\nи кофе\n") and text.startswith("\n20")
        view = do(port, session, view, "All Documents", noteContent1="draft")
        form = do(port, session, view, "Create New Document")
        do(port, session, form, "Create Document", fileName="", error="Type a name")
        view = do(port, session, form, "Create Document", fileName="Работа")
        assert titles(view) == ["Работа", "Tezbar Notes"] and "Default" in texts(row(view, "Tezbar Notes"))
        view = do(port, session, view, "Set as Default", row(view, "Работа"))
        assert "Default" in texts(row(view, "Работа"))
        view = port.act(session, view["root"]["props"]["backActionId"])
        assert field(view, "noteContent1")["defaultValue"] == "draft" and "goes to: Работа" in about(view)
        view = do(port, session, view, "Send to Tezbar Notes", noteContent1="draft")
        do(port, session, view, "Send Note", noteContent1="second")
        assert google.notes[1][0] == "doc-1"
        for failure, words in (((503, "x"), "503"), ((403, {"error": {"details": [{"reason": "SERVICE_DISABLED"}]}}), "Google Docs API")):
            google.fail = failure
            session, view = port.open("index", preferences=NOTES)
            assert words in blank(view)[1]
            google.fail = None
            assert "goes to: Работа" in about(do(port, session, view, "Refresh"))
        google.files["doc-2"]["trashed"] = True
        session, view = port.open("index", preferences=NOTES)
        do(port, session, view, "Send Note", noteContent0="lost", error="no longer exists")
        assert len(google.notes) == 2
        google.withdrawn = True
        session, view = port.open("index", preferences=NOTES)
        assert "Sign in again" in markdown(view)
        assert calls(port, "blur")[-1] == {"suppress": False}
        for secret in SECRETS:
            private(port, view, secret=secret)


def test_notes_sign_out(data):
    google = Google()
    with harness.web(google.routes) as (origin, seen), port_of("note-in-google-doc", data, origin, open=True, blur=True, confirm=yes) as port:
        session, view = port.open("index", preferences=NOTES)
        view = google.sign_in(port, session, view)
        view = do(port, session, view, "Sign Out")
        assert "Signed out" in notice(view) and any(path == "/revoke" for _, _, path, *_ in seen)
        assert "Sign in with Google" in markdown(port.open("index", preferences=NOTES)[1])


# ---- OpenClaw. The commands that connect need encryption for the current user.

METHODS = ["sessions.create", "sessions.list", "sessions.cleanup", "chat.send", "chat.history", "chat.abort", "tasks.list", "agents.list",
           "node.list", "channels.status", "usage.cost", "logs.tail", "gateway.restart.preflight", "gateway.restart.request"]
LOCAL = {"connectionMode": "local", "token": KEY}


class Refused(Exception):
    def __init__(self, message="no", **details):
        self.error = {"code": "INVALID_REQUEST", "message": message, "details": details}


class Gateway:
    """A small OpenClaw Gateway: WebSocket, handshake and the requests a test answers."""

    def __init__(self):
        self.seen, self.logins, self.upgrades = [], [], []
        self.answers, self.status, self.methods = {}, None, METHODS
        self.welcome = lambda params: {}

    @contextmanager
    def running(self, home):
        gateway = self

        class Handler(socketserver.StreamRequestHandler):
            def handle(self):
                try:
                    gateway.serve(self)
                except (OSError, EOFError):
                    pass

        class Server(socketserver.ThreadingTCPServer):
            daemon_threads, allow_reuse_address = True, True
        with Server(("127.0.0.1", 0), Handler) as server:
            Thread(target=server.serve_forever, daemon=True).start()
            self.env = {"TEZBAR_PORT_GATEWAY": f"127.0.0.1:{server.server_address[1]}", "TEZBAR_PORT_HOME": str(home)}
            try:
                yield self
            finally:
                server.shutdown()

    def serve(self, link):
        path = link.rfile.readline().decode().split(" ")[1]
        headers = {}
        while line := link.rfile.readline().decode().strip():
            name, value = line.split(":", 1)
            headers[name.lower()] = value.strip()
        self.upgrades.append((path, headers))
        if self.status:
            link.wfile.write(f"HTTP/1.1 {self.status} No\r\nContent-Length: 0\r\n\r\n".encode())
            return
        proof = base64.b64encode(hashlib.sha1((headers["sec-websocket-key"] + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()).digest()).decode()
        link.wfile.write(f"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {proof}\r\n\r\n".encode())
        self.tell(link, {"type": "event", "event": "connect.challenge", "payload": {"nonce": "nonce-1", "ts": 1_700_000_000_000}})
        while (frame := self.read(link)) is not None:
            method, params = frame["method"], frame.get("params")
            (self.logins if method == "connect" else self.seen).append(params if method == "connect" else (method, params))
            try:
                payload = self.hello(params) if method == "connect" else self.answers.get(method, {})
                if callable(payload):
                    payload = payload(params, lambda event: self.tell(link, {"type": "event", "event": "chat", "payload": event}),
                                      lambda value: self.tell(link, {"type": "res", "id": frame["id"], "ok": True, "payload": value}))
                    if payload is None:
                        continue
                self.tell(link, {"type": "res", "id": frame["id"], "ok": True, "payload": payload})
            except Refused as refused:
                self.tell(link, {"type": "res", "id": frame["id"], "ok": False, "error": refused.error})

    def hello(self, params):
        assert params["minProtocol"] <= 4 <= params["maxProtocol"] and params["role"] == "operator"
        device = params["device"]
        key = base64.urlsafe_b64decode(device["publicKey"] + "=")
        assert device["id"] == hashlib.sha256(key).hexdigest() and (device["nonce"], device["signedAt"]) == ("nonce-1", 1_700_000_000_000)
        return {"type": "hello-ok", "protocol": 4, "server": {"version": "2026.12.20"}, "features": {"methods": self.methods, "events": ["chat"]},
                "snapshot": {"presence": [{}, {}], "health": {"ok": True}}, "auth": self.welcome(params)}

    @staticmethod
    def tell(link, value):
        body = json.dumps(value).encode()
        size = bytes([len(body)]) if len(body) < 126 else b"\x7e" + struct.pack(">H", len(body)) if len(body) < 65536 else b"\x7f" + struct.pack(">Q", len(body))
        link.wfile.write(b"\x81" + size + body)

    @staticmethod
    def read(link):
        def take(count):
            data = link.rfile.read(count)
            if len(data) < count:
                raise EOFError
            return data
        while True:
            kind, size = take(2)
            assert size & 0x80, "a client has to mask its frames"
            size &= 0x7F
            size = struct.unpack(">H", take(2))[0] if size == 126 else struct.unpack(">Q", take(8))[0] if size == 127 else size
            mask, body = take(4), take(size)
            body = bytes(b ^ mask[i % 4] for i, b in enumerate(body))
            if kind & 0x0F == 8:
                return None
            if kind & 0x0F == 1:
                return json.loads(body)

    def named(self, method):
        return [params for name, params in self.seen if name == method]


def says(*parts, **ending):
    """An agent that answers in pieces."""
    def answer(params, event, reply):
        run = {"runId": "run-7", "sessionKey": params["sessionKey"], "seq": 1}
        reply({"runId": "run-7", "status": "started"})
        event({**run, "state": "status", "phase": "starting_model"})
        for part in parts:
            event({**run, "state": "delta", "deltaText": part})
        event({**run, "state": "final", **ending})
    return answer


@contextmanager
def openclaw(data, gateway, **effects):
    home = Path(data) / "home"
    home.mkdir(parents=True, exist_ok=True)
    with gateway.running(home), port_of("openclaw", Path(data) / "own", env={**gateway.env, **effects.pop("env", {})}, **effects) as port:
        yield port


def configure(data, text):
    folder = Path(data) / "home" / ".openclaw"
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "openclaw.json").write_text(text, encoding="utf-8")


def test_openclaw_explains_a_missing_or_unsafe_setup(data):
    gateway = Gateway()
    wrong = {"Choose in the extension settings": {}, "no OpenClaw configuration": {"connectionMode": "config"},
             "Enter the Gateway URL": {"connectionMode": "tailscale"}, "begins with wss://": {"connectionMode": "network", "endpoint": "ws://10.0.0.5:18789"},
             "both the client ID": {"connectionMode": "cloudflare", "endpoint": "cf.example", "cloudflareAuthMode": "service-token"}}
    with openclaw(data, gateway, settings=True, open=True) as port:
        for words, prefs in wrong.items():
            session, _ = port.open("status", preferences=prefs)
            view = until(port, session)
            assert words in plain(markdown(view)) and buttons(view)[0] == "Open Settings", markdown(view)
            port.open("open-webchat", preferences=prefs, error=words)
        session, _ = port.open("local-gateway", preferences={"connectionMode": "tailscale", "endpoint": "ts.example"})
        assert "this computer only" in blank(until(port, session))[1]
        configure(data, "{ broken")
        session, _ = port.open("control-center", preferences={"connectionMode": "config"})
        assert "could not read" in blank(until(port, session))[1]
        assert calls(port, "open") == []
    assert gateway.upgrades == []


def test_openclaw_opens_the_control_ui(data):
    configure(data, "// JSON5\n{gateway: {mode: 'remote', remote: {url: 'wss://far.example/claw/', token: 'x'}}}")
    with openclaw(data, Gateway(), open=True) as port:
        for prefs, address in (({"connectionMode": "config"}, "https://far.example/claw"), ({"connectionMode": "local"}, "http://127.0.0.1:18789"),
                               ({"connectionMode": "network", "endpoint": "https://lan.example:8443/"}, "https://lan.example:8443")):
            session, _ = port.open("open-webchat", preferences=prefs)
            assert calls(port, "open")[-1]["target"].rstrip("/") == address
        before = len(port.calls)
        port.refresh(session)
        assert len(port.calls) == before


def test_openclaw_pairs_this_computer(data):
    gateway, state = Gateway(), {"approved": False}

    def welcome(params):
        if params.get("auth") == {"deviceToken": "device-token-1"} and state["approved"]:
            return {"deviceToken": "device-token-1", "scopes": params["scopes"]}
        if params.get("auth"):
            raise Refused(code="AUTH_DEVICE_TOKEN_MISMATCH")
        if not state["approved"]:
            raise Refused("pairing required", code="PAIRING_REQUIRED", requestId="req-1")
        return {"deviceToken": "device-token-1", "scopes": ["operator.read", "operator.write"]}
    gateway.welcome = welcome
    prefs = {"connectionMode": "tailscale", "endpoint": "https://claw.tail.example/"}
    with openclaw(data, gateway, copy=True, open=True) as port:
        session, _ = port.open("status", preferences=prefs)
        view = until(port, session)
        assert "openclaw devices approve req-1" in plain(markdown(view)) and buttons(view)[0] == "Copy Approval Command"
        do(port, session, view, "Copy Approval Command")
        assert calls(port, "copy") == [{"text": "openclaw devices approve req-1"}]
        state["approved"] = True
        do(port, session, view, "Refresh")
        view = until(port, session)
        facts = labels(view["root"])
        assert "Connected" in markdown(view) and (facts["Gateway"], facts["Connection"], facts["OpenClaw"], facts["Connected Clients"]) == (
            "wss://claw.tail.example", "Tailscale", "2026.12.20", "2")
        do(port, session, view, "Copy Gateway URL")
        do(port, session, view, "Open Control UI")
        assert calls(port, "copy")[-1]["text"] == "wss://claw.tail.example" and calls(port, "open")[0]["target"].startswith("https://claw.tail.example")
    with openclaw(data, gateway) as port:
        session, _ = port.open("status", preferences=prefs)
        assert "Connected" in markdown(until(port, session))
        assert gateway.logins[-1]["auth"] == {"deviceToken": "device-token-1"}
        # The Gateway forgot this computer: it asks again instead of failing forever.
        state["approved"] = False
        session, _ = port.open("status", preferences=prefs)
        assert "openclaw devices approve" in plain(markdown(until(port, session)))
        private(port, secret="device-token-1")
    assert len({login["device"]["id"] for login in gateway.logins}) == 1
    assert {path for path, _ in gateway.upgrades} == {"/claw.tail.example/"}


def test_openclaw_answers_a_question(data):
    gateway = Gateway()
    gateway.answers = {"sessions.create": {"ok": True, "key": "agent:main:1"}, "chat.send": says("При", "вет 👋")}
    with openclaw(data, gateway, copy=True, paste=True) as port:
        session, _ = port.open("ask", preferences=LOCAL, arguments={"question": "Как дела?"})
        view = until(port, session)
        assert markdown(view) == "Привет 👋", view
        do(port, session, view, "Copy Answer")
        do(port, session, view, "Copy Question and Answer")
        assert [c["text"] for c in calls(port, "copy")] == ["Привет 👋", "Как дела?\n\nПривет 👋"]
        assert "Pasted" in notice(do(port, session, view, "Paste Answer"))
        form = do(port, session, view, "Edit Question")
        assert field(form, "question")["defaultValue"] == "Как дела?"
        session, form = port.open("ask", preferences=LOCAL)
        do(port, session, form, "Ask OpenClaw", question=" ", error="Type a question")
        gateway.answers["chat.send"] = says(message={"content": [{"type": "text", "text": "Whole"}]})
        do(port, session, form, "Ask OpenClaw", question="And?")
        assert markdown(until(port, session)) == "Whole"
        private(port, view)
    assert gateway.logins[0]["auth"] == {"token": KEY} and gateway.logins[0]["scopes"] == ["operator.read", "operator.write"]
    created, sent = gateway.named("sessions.create")[0], gateway.named("chat.send")[0]
    assert (created["agentId"], created["label"]) == ("main", "Как дела?") and created["idempotencyKey"]
    assert (sent["sessionKey"], sent["message"], sent["deliver"], sent["agentId"]) == ("agent:main:1", "Как дела?", False, "main")


def test_openclaw_failures_are_readable_and_end(data):
    gateway = Gateway()
    gateway.answers = {"sessions.create": {"ok": True, "key": "k"}, "chat.send": says("Fine")}

    def failing(code=None, message="no", **more):
        def welcome(_):
            raise Refused(message, code=code, **more)
        return welcome

    def broken(params, event, reply):
        reply({"runId": "r", "status": "started"})
        event({"runId": "r", "sessionKey": "k", "seq": 1, "state": "error", "errorMessage": "The model is overloaded"})
    cases = [({"status": 502}, "HTTP 502"), ({"status": 404}, "Check the address"), ({"welcome": failing("AUTH_TOKEN_MISMATCH")}, "did not accept the sign-in"),
             ({"welcome": failing(message=f"odd {KEY}")}, "odd [hidden]"), ({"methods": ["chat.send"]}, "does not offer"), ({"chat": broken}, "model is overloaded"),
             ({"chat": says()}, "without a written answer")]
    with openclaw(data, gateway, settings=True) as port:
        session, form = port.open("ask", preferences=LOCAL)
        do(port, session, form, "Ask OpenClaw", question="Hi")
        until(port, session)
        for change, words in cases:
            usual = gateway.status, gateway.welcome, gateway.methods, gateway.answers["chat.send"]
            gateway.status, gateway.welcome = change.get("status"), change.get("welcome", gateway.welcome)
            gateway.methods, gateway.answers["chat.send"] = change.get("methods", METHODS), change.get("chat", usual[3])
            session, _ = port.open("ask", preferences=LOCAL, arguments={"question": "Hi"})
            view = until(port, session)
            assert words in plain(markdown(view)), markdown(view)
            assert buttons(view)[0] == ("Open Settings" if "sign-in" in words else "Try Again")
            private(port, view)
            gateway.status, gateway.welcome, gateway.methods, gateway.answers["chat.send"] = usual
            do(port, session, view, "Try Again")
            assert markdown(until(port, session)) == "Fine"


def test_openclaw_stops_the_agent(data):
    gateway, stopped = Gateway(), Event()

    def slow(params, event, reply):
        reply({"runId": "slow-1", "status": "started"})
        event({"runId": "slow-1", "sessionKey": "k", "seq": 1, "state": "delta", "deltaText": "Part"})

    def abort(params, *_):
        stopped.set()
        return {"ok": True}
    gateway.answers = {"sessions.create": {"ok": True, "key": "k"}, "chat.send": slow, "chat.abort": abort}
    with openclaw(data, gateway) as port:
        session, _ = port.open("ask", preferences=LOCAL, arguments={"question": "Hi"})
        view = until(port, session, lambda v: "Part" in markdown(v))
        view = do(port, session, view, "Stop")
        assert finished(view) and "You stopped" in markdown(view) and markdown(view).startswith("Part")
        assert stopped.wait(5) and gateway.named("chat.abort") == [{"sessionKey": "k", "runId": "slow-1"}]


def test_openclaw_works_on_copied_and_selected_text(data):
    gateway = Gateway()
    gateway.answers = {"sessions.create": {"ok": True, "key": "k"}, "chat.send": says("Done")}
    chosen = {"select": NOTHING, "read": ""}
    with openclaw(data, gateway, select=lambda _: chosen["select"], read=lambda _: chosen["read"], paste=True) as port:
        session, view = port.open("clipboard", preferences=LOCAL)
        assert "no text on the clipboard" in markdown(view)
        chosen["read"] = "Скопировано 👋"
        view = do(port, session, view, "Try Again")
        assert about(view) == "Скопировано 👋"
        do(port, session, view, "Ask OpenClaw", prompt="")
        assert markdown(until(port, session)) == "Done"
        session, view = port.open("selected-text", preferences=LOCAL)
        assert "Use Clipboard Text" in buttons(view)
        chosen["select"] = "fn main() {}"
        session, view = port.open("selected-text", preferences=LOCAL)
        assert len(items(view)) == 10 and "fn main" in beside(view, "Explain Code")[0]
        do(port, session, view, "Explain Code")
        view = until(port, session)
        assert markdown(view) == "Done"
        do(port, session, view, "Paste Result")
        assert calls(port, "paste") == [{"text": "Done"}]
        assert len(items(do(port, session, view, "Choose Another Request"))) == 10
    asked = [p["message"] for p in gateway.named("chat.send")]
    assert asked[0].startswith("What is this?") and asked[0].endswith("Скопировано 👋") and asked[1].endswith("fn main() {}")


def test_openclaw_keeps_conversations(data):
    gateway = Gateway()
    gateway.answers = {"sessions.create": {"ok": True, "key": "agent:main:9"}, "chat.send": says("Hello"), "chat.history": {"messages": []}}
    with openclaw(data, gateway, copy=True, confirm=yes) as port:
        session, view = port.open("chat", preferences=LOCAL)
        assert titles(view) == ["New Conversation"]
        view = do(port, session, view, "Start Conversation")
        assert blank(view)[0] == "Say something to your agent"
        view = port.search(session, "Привет")
        do(port, session, view, "Send Message")
        view = until(port, session)
        assert beside(view, "Привет")[0] == "> Привет\n\nHello"
        form = do(port, session, view, "Write a Longer Message")
        do(port, session, form, "Send Message", **{"message-1": "Ещё\nодин"})
        view = until(port, session)
        assert titles(view) == ["Ещё один", "Привет"]
        for title in ("Copy Answer", "Copy Message", "Copy Session Key", "Copy Full Conversation"):
            do(port, session, view, title, items(view)[0])
        assert [c["text"] for c in calls(port, "copy")] == ["Hello", "Ещё\nодин", "agent:main:9", "You:\nПривет\n\nOpenClaw:\nHello\n\nYou:\nЕщё\nодин\n\nOpenClaw:\nHello"]
        view = port.act(session, view["root"]["props"]["backActionId"])
        assert titles(view) == ["New Conversation", "Привет"]
        # One session for the whole conversation; the Gateway remembers what was said.
        assert len(gateway.named("sessions.create")) == 1 and [p["message"] for p in gateway.named("chat.send")] == ["Привет", "Ещё\nодин"]
    gateway.answers["chat.history"] = {"messages": [{"role": "user", "content": "From the phone", "timestamp": 1_700_000_000_000},
                                                    {"role": "assistant", "content": [{"type": "text", "text": "Yes"}]}]}
    with openclaw(data, gateway, confirm=yes) as port:
        session, view = port.open("chat", preferences=LOCAL)
        assert titles(port.search(session, "нет такого")) == [] and blank(port.search(session, "нет такого"))[0] == "No conversation found"
        view = port.search(session, "привет")
        do(port, session, view, "Open Conversation", row(view, "Привет"))
        view = until(port, session)
        assert titles(view) == ["From the phone"] and "Yes" in beside(view, "From the phone")[0]
        assert gateway.named("chat.history")[-1]["sessionKey"] == "agent:main:9"
        # The text that found the conversation is not a message.
        assert field(do(port, session, view, "Send Message"), "message-1")
        gateway.status = 503
        session, view = port.open("chat", preferences=LOCAL)
        do(port, session, view, "Open Conversation", row(view, "Привет"))
        view = until(port, session)
        assert titles(view) == ["From the phone", "Could not load newer messages"] and "HTTP 503" in beside(view, "Could not load newer messages")[0]
        gateway.status = None
        do(port, session, view, "Reload Conversation")
        assert titles(until(port, session)) == ["From the phone"]
        session, view = port.open("chat", preferences=LOCAL)
        view = do(port, session, view, "Remove Conversation…")
        assert titles(view) == ["New Conversation"] and "keeps its session" in calls(port, "confirm")[0]["detail"]


OVERVIEW = {
    "tasks.list": {"tasks": [{"id": "t-1", "title": "Починить тест", "status": "running", "childSessionKey": "agent:main:5", "agentId": "main", "updatedAt": 1_700_000_000_000,
                              "progressSummary": "Half way", "toolUseCount": 3}]},
    "sessions.list": {"sessions": [{"key": "agent:main:5", "displayName": "Tests", "agentId": "main", "model": "m-1", "lastMessagePreview": "ok", "totalTokens": 1200, "unread": True}], "totalCount": 41},
    "agents.list": {"defaultId": "main", "agents": [{"id": "main", "identity": {"name": "Клешня", "emoji": "🦞"}, "model": {"primary": "m-1"}}]},
    "node.list": {"nodes": [{"nodeId": "n-1", "displayName": "Phone", "connected": False}]},
    "channels.status": {"channelOrder": ["telegram"], "channelLabels": {"telegram": "Telegram"}, "channelAccounts": {"telegram": [{"accountId": "a", "connected": True, "lastError": "slow"}]}},
    "usage.cost": {"totals": {"totalCost": 1.25, "totalTokens": 5000}, "daily": [{}, {}]},
}


def test_openclaw_shows_an_overview(data):
    gateway = Gateway()
    gateway.answers = {**OVERVIEW, "chat.history": {"messages": [{"role": "user", "content": "Start"}, {"role": "assistant", "content": "Working"}]}}
    with openclaw(data, gateway, copy=True, open=True) as port:
        session, _ = port.open("control-center", preferences=LOCAL)
        view = until(port, session)
        assert titles(view) == ["Gateway", "Usage", "Починить тест", "Tests", "🦞 Клешня", "Phone", "Telegram"], titles(view)
        assert beside(view, "Gateway")[1]["Sessions"] == "41" and texts(row(view, "Usage")) == ["$1.2500"]
        assert "Half way" in beside(view, "Починить тест")[0] and beside(view, "Tests")[1]["Tokens"] == "1200"
        assert texts(row(view, "🦞 Клешня")) == ["Default"] and "slow" in beside(view, "Telegram")[0]
        do(port, session, view, "Copy Task ID", row(view, "Починить тест"))
        assert calls(port, "copy") == [{"text": "t-1"}]
        hook = view["root"]["props"]["searchBarAccessory"]["props"]["actionId"]
        assert titles(port.act(session, hook, value="agents")) == ["🦞 Клешня"]
        view = port.act(session, hook, value="all")
        do(port, session, view, "Continue Session", row(view, "Tests"))
        view = until(port, session)
        assert titles(view) == ["Start"] and gateway.named("chat.history")[0]["sessionKey"] == "agent:main:5"
        port.act(session, view["root"]["props"]["backActionId"])
        view = until(port, session)
        assert "Tests" in titles(view)

        def refuse(*_):
            raise Refused("tasks are broken")
        gateway.answers["tasks.list"], gateway.methods = refuse, [m for m in METHODS if m != "usage.cost"]
        do(port, session, view, "Refresh")
        view = until(port, session)
        assert "tasks are broken" in beside(view, "Tasks could not be loaded")[0] and "usage.cost" in plain(beside(view, "Usage could not be loaded")[0])
    gateway.status = 502
    with openclaw(data, gateway) as port:
        # The last overview is still useful, and says how old it is.
        session, _ = port.open("control-center", preferences=LOCAL)
        view = until(port, session)
        assert "HTTP 502" in beside(view, "Could not refresh")[0] and "Tests" in titles(view)
        session, _ = port.open("control-center", preferences={"connectionMode": "tailscale", "endpoint": "other.example"})
        view = until(port, session)
        assert blank(view)[0] == "The Gateway is not available" and "HTTP 502" in blank(view)[1]
        gateway.status = None
        do(port, session, view, "Refresh")
        assert "Tests" in titles(until(port, session))


def test_openclaw_looks_after_the_local_gateway(data):
    gateway, answer = Gateway(), {"response": 0}
    lines = ['{"time":"2023-11-14T22:13:20Z","level":"info","message":"ready"}', "просто строка\u0007"]
    gateway.answers = {"logs.tail": {"file": "x", "cursor": 1, "size": 1, "lines": lines, "truncated": True}}
    with openclaw(data, gateway, copy=True, confirm=lambda _: answer) as port:
        session, _ = port.open("local-gateway", preferences={**LOCAL, "agentId": "ops"})
        view = until(port, session)
        assert titles(view) == ["просто строка", "ready"] and texts(row(view, "ready"))[0] == "info"
        do(port, session, view, "Copy Log Record", row(view, "ready"))
        assert calls(port, "copy") == [{"text": lines[0]}]
        do(port, session, view, "Request Gateway Restart…")
        assert [m for m, _ in gateway.seen] == ["logs.tail"], "nothing happens without a yes"
        answer["response"] = 1
        assert "asked to restart" in notice(do(port, session, view, "Request Gateway Restart…"))
        assert [m for m, _ in gateway.seen[1:]] == ["gateway.restart.preflight", "gateway.restart.request"]
        assert "cleaned up" in notice(do(port, session, view, "Run Session Cleanup…"))
        assert gateway.named("sessions.cleanup") == [{"agent": "ops", "allAgents": False}]
        assert "“ops”" in calls(port, "confirm")[-1]["detail"]
        view = until(port, session)

        def refuse(*_):
            raise Refused("agents are busy")
        gateway.answers["gateway.restart.preflight"] = refuse
        do(port, session, view, "Request Gateway Restart…", error="agents are busy")
        assert len(gateway.named("gateway.restart.request")) == 1
        gateway.status = 500
        do(port, session, view, "Refresh")
        view = until(port, session)
        assert "HTTP 500" in beside(view, "Could not refresh")[0] and "ready" in titles(view)
        gateway.status = None
        do(port, session, view, "Refresh")
        assert titles(until(port, session)) == ["просто строка", "ready"]
    # Only maintenance has the rights of an administrator, with an identity of its own.
    rights = {tuple(login["scopes"]): login["device"]["id"] for login in gateway.logins}
    assert set(rights) == {("operator.read", "operator.write"), ("operator.read", "operator.admin")} and len(set(rights.values())) == 2


def test_openclaw_goes_through_cloudflare(data):
    gateway, folder = Gateway(), data / "tools"
    folder.mkdir()
    claims = base64.urlsafe_b64encode(json.dumps({"exp": 4_000_000_000}).encode()).decode().rstrip("=")
    token = f"head.{claims}.PRIVATE-SIGNATURE"
    script = f"""import sys
from pathlib import Path
here = Path({str(folder)!r})
with open(here / "log", "a") as log:
    log.write(" ".join(sys.argv[1:]) + "\\n")
if sys.argv[2] == "login":
    (here / "signed-in").touch()
if not (here / "signed-in").exists():
    print("PRIVATE-REASON", file=sys.stderr)
    sys.exit(1)
print("Successfully fetched your token:\\n\\n{token}\\n")
"""
    if os.name == "nt":
        (folder / "tool.py").write_text(script, encoding="utf-8")
        program, text = folder / "cloudflared.cmd", f'@"{sys.executable}" -I "{folder / "tool.py"}" %*\n'
    else:
        program, text = folder / "cloudflared", f"#!{sys.executable} -I\n{script}"
    prefs = {"connectionMode": "cloudflare", "endpoint": "cf.example", "cloudflareAuthMode": "browser"}
    with openclaw(data, gateway, open=True, env={"PATH": str(folder)}) as port:
        session, _ = port.open("status", preferences=prefs)
        view = until(port, session)
        assert "cloudflared" in markdown(view) and buttons(view)[0] == "Install Cloudflared"
        do(port, session, view, "Install Cloudflared")
        assert "developers.cloudflare.com" in calls(port, "open")[0]["target"]
        program.write_text(text, encoding="utf-8")
        program.chmod(0o755)
        do(port, session, view, "Refresh")
        view = until(port, session)
        assert "Sign in to Cloudflare Access first" in markdown(view) and buttons(view)[0] == "Sign In to Cloudflare Access"
        assert "PRIVATE" not in json.dumps(view) and gateway.upgrades == []
        do(port, session, view, "Sign In to Cloudflare Access")
        view = until(port, session, seconds=30)
        assert "Connected" in markdown(view) and labels(view["root"])["Cloudflare Access"] == "Browser sign-in"
        private(port, view, secret="PRIVATE-SIGNATURE")
        gateway.status = 403
        do(port, session, view, "Refresh")
        view = until(port, session)
        assert buttons(view)[0] == "Sign In to Cloudflare Access"
        gateway.status = None
        service = {**prefs, "cloudflareAuthMode": "service-token", "cloudflareAccessClientId": "id.access", "cloudflareAccessClientSecret": "cf-secret-1"}
        session, _ = port.open("status", preferences=service)
        view = until(port, session)
        assert "Connected" in markdown(view)
        private(port, view, secret="cf-secret-1")
    log = (folder / "log").read_text().splitlines()
    assert log == ["access token --app=https://cf.example", "access login --app=https://cf.example --no-verbose --auto-close",
                   "access token --app=https://cf.example", "access token --app=https://cf.example"]
    path, headers = gateway.upgrades[0]
    assert path == "/cf.example/" and headers["cf-access-token"] == token
    assert (gateway.upgrades[-1][1]["cf-access-client-id"], gateway.upgrades[-1][1]["cf-access-client-secret"]) == ("id.access", "cf-secret-1")


if __name__ == "__main__":
    run(globals())
