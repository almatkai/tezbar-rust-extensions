"""Protocol tests for the ai-services lane. Run through tools/verify.py."""
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import base64
import json
from pathlib import Path
import sys
from threading import Event, Lock, Thread
import time
from urllib.parse import parse_qs, urlsplit
from uuid import uuid4

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import FakeTools, MAC, Port, action, items, mac_only, nodes, run, titles, web, windows_only  # noqa: E402

BINS = sys.argv[1]
KEY = "TEST-KEY-0123456789"
PNG = base64.b64encode(b"\x89PNG\r\n\x1a\n" + b"0" * 32).decode()


# ---- Helpers

def markdown(view):
    return view["root"]["props"]["markdown"]


def button_titles(view):
    return [a["title"] for a in view["actions"]]


def details(view):
    return [p["markdown"] for p in items(view, "List.Item.Detail")]


def empty(view):
    return items(view, "List.EmptyView")[0]


def field(view, name):
    """The props of the form field whose id is `name`, with or without a changing suffix."""
    for node in nodes(view["root"]):
        key = (node.get("props") or {}).get("id", "")
        if node["type"].startswith("Form.") and (key == name or key.startswith((name + "-", name + "~"))):
            return node["props"]
    raise AssertionError(f"No field {name}")


def dropdown(view):
    return view["root"]["props"]["searchBarAccessory"]


def options(view):
    return [n["props"]["value"] for n in nodes(dropdown(view)) if n["type"] == "List.Dropdown.Item"]


def back(view):
    return view["root"]["props"]["backActionId"]


def until(port, session, check, seconds=15):
    """Redraws like the app does after `invalidate`, until the view satisfies `check`."""
    end = time.monotonic() + seconds
    while True:
        view = port.refresh(session)
        if view.get("mode") == "view" and check(view):
            return view
        assert time.monotonic() < end, f"Timed out; last view: {json.dumps(view, ensure_ascii=False)[:1200]}"
        time.sleep(0.05)


def private(port, seen=()):
    """The key is in no file and no address."""
    for path in port.data.rglob("*"):
        if path.is_file():
            assert KEY.encode() not in path.read_bytes(), path
    for call in seen:
        assert KEY not in call["path"], call["path"]


class CapturePort(Port):
    """A host that offers capture targets, as Tezbar beta.35 does on Windows."""

    def request(self, method, *, error=None, **params):
        if method == "initialize":
            params["hostFeatures"] = ["screen.capture.targets.v1"]
        return super().request(method, error=error, **params)


# ---- A fake Gemini that streams

def chunk(text=None, finish=None, **extra):
    candidate = {}
    if text is not None:
        candidate["content"] = {"role": "model", "parts": [{"text": text}]}
    if finish:
        candidate["finishReason"] = finish
    return {"candidates": [candidate], **extra}


def says(*parts):
    """A complete streamed answer."""
    return [*(chunk(p) for p in parts), chunk("", "STOP")]


CUT = object()


@contextmanager
def gemini(answer):
    """`answer(call)` returns (status, json) or a list of events: dicts are sent as SSE, an
    Event is waited for, CUT drops the connection. `call` has path, headers and body."""
    seen, lock, gone = [], Lock(), Event()

    class Handler(BaseHTTPRequestHandler):
        def _any(self):
            body = self.rfile.read(int(self.headers.get("Content-Length") or 0))
            call = {"path": self.path, "headers": {k.lower(): v for k, v in self.headers.items()},
                    "body": json.loads(body) if body else None}
            with lock:
                seen.append(call)
            reply = answer(call)
            if isinstance(reply, tuple):
                data = json.dumps(reply[1]).encode()
                self.send_response(reply[0])
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                try:
                    self.wfile.write(data)
                except OSError:  # the test ended first
                    gone.set()
                return
            self.close_connection = True
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            try:
                for event in reply:
                    if event is CUT:
                        return
                    if isinstance(event, Event):
                        assert event.wait(20), "The test never opened the gate"
                        continue
                    self.wfile.write(f"data: {json.dumps(event, ensure_ascii=False)}\r\n\r\n".encode())
                    self.wfile.flush()
            except OSError:
                gone.set()

        do_GET = do_POST = _any

        def log_message(self, *_):
            pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    server.daemon_threads = True
    server.gone = gone
    Thread(target=server.serve_forever, daemon=True).start()
    try:
        yield f"http://127.0.0.1:{server.server_port}", seen, gone
    finally:
        server.shutdown()
        server.server_close()


def asked(call):
    """(system text, last user parts) of a request."""
    body = call["body"]
    system = body.get("systemInstruction", {}).get("parts", [{}])[0].get("text", "")
    return system, body["contents"][-1]["parts"]


def streams(seen):
    return [c for c in seen if ":streamGenerateContent" in c["path"]]


def gem(data, origin, effects=None, kind=Port):
    return kind(BINS, LANE, "raycast-gemini", data, effects or {}, origin)


PREFS = {"apiKey": KEY}
finished = lambda view: not view["root"]["props"].get("isLoading")  # noqa: E731


# ---- Gemini: one question

def test_gemini_ask_ai_streams_then_copies_and_remembers(data):
    gate = Event()
    with gemini(lambda _: [chunk("Привет, "), gate, chunk("мир 👋"), chunk("", "STOP")]) as (origin, seen, _):
        with gem(data, origin, {"host.clipboard.write": True, "host.window.launchCommand": True}) as port:
            session, view = port.open("askAI", preferences=PREFS, arguments={"query": "Say hello"})
            assert not finished(view) and button_titles(view) == ["Stop"], view
            view = until(port, session, lambda v: "Привет" in markdown(v))
            assert "мир" not in markdown(view) and not finished(view), "the first part shows before the end"
            stop = action(view, "Stop")
            assert stop == action(port.refresh(session), "Stop"), "a redraw keeps the action id"
            gate.set()
            view = until(port, session, finished)
            assert markdown(view) == "Привет, мир 👋", view
            assert port.events, "the extension asked for redraws"
            port.act(session, action(view, "Copy Answer"))
            assert "Привет, мир 👋" in json.dumps(port.calls[-1], ensure_ascii=False), port.calls
            port.act(session, action(view, "View History"))
            assert port.calls[-1][1]["commandName"] == "history", port.calls
            port.dispose(session)
            call = streams(seen)[0]
            assert call["path"] == ("/generativelanguage.googleapis.com/v1beta/models/"
                                    "gemini-3.5-flash-lite:streamGenerateContent?alt=sse"), call["path"]
            assert call["headers"]["x-goog-api-key"] == KEY
            assert asked(call)[1] == [{"text": "Say hello"}]
            _, view = port.open("history", preferences=PREFS)
            assert titles(view) == ["Say hello"] and "мир" in details(view)[0], view
            private(port, seen)


def test_gemini_ask_ai_form_takes_a_picture_and_selected_text(data):
    picture, fake = data / "кот.png", data / "fake.png"
    picture.write_bytes(base64.b64decode(PNG))
    fake.write_text("not a picture")
    with gemini(lambda _: says("A cat")) as (origin, seen, _):
        with gem(data / "d", origin, {"host.selection.read": "selected 👋"}) as port:
            session, view = port.open("askAI", preferences=PREFS)
            assert view["root"]["type"] == "Form"
            view = port.act(session, action(view, "Append Selected Text"), query="Look: ")
            text = field(view, "query")
            assert text["value"] == "Look: selected 👋" and text["replacementBase"] == "Look: ", text
            view = port.act(session, action(view, "Ask Gemini"), query="Look", files=[str(fake)])
            assert "Gemini accepts" in json.dumps(view) and field(view, "query")["value"] == "Look", view
            view = port.act(session, action(view, "Ask Gemini"), query="  ", files=[])
            assert "Type a question first" in json.dumps(view) and not seen, view
            port.act(session, action(view, "Ask Gemini"), query="Look", files=[str(picture)])
            view = until(port, session, finished)
            assert markdown(view) == "A cat"
            assert asked(seen[0])[1] == [{"inlineData": {"mimeType": "image/png", "data": PNG}}, {"text": "Look"}]
            view = port.act(session, action(view, "New Question"))
            assert view["root"]["type"] == "Form" and field(view, "query")["value"] == "", view


SELECTION_COMMANDS = {
    "askAboutSelectedText": ("answer the question", True), "summarize": ("main points", False),
    "explain": ("plain words", False), "comment": ("comments", True), "friendly": ("friendly", True),
    "professional": ("professional", True), "synonym": ("synonym", True), "grammar": ("grammar", True),
    "longer": ("Expand", True), "shorter": ("Shorten", True), "translate": ("into English", True),
}


def test_gemini_selected_text_commands_send_their_own_instruction(data):
    effects = {"host.selection.read": "The quick fox", "host.clipboard.pasteText": True, "host.clipboard.write": True}
    with gemini(lambda _: says("Result")) as (origin, seen, _):
        with gem(data, origin, effects) as port:
            for command, (word, pastes) in SELECTION_COMMANDS.items():
                session, _ = port.open(command, preferences=PREFS)
                view = until(port, session, finished)
                assert markdown(view) == "Result", (command, view)
                system, parts = asked(seen[-1])
                assert word in system and parts == [{"text": "The quick fox"}], (command, system, parts)
                assert (view["actions"][0]["title"] == "Paste Answer") == pastes, (command, button_titles(view))
                port.act(session, view["actions"][0]["id"])
                expected = "host.clipboard.pasteText" if pastes else "host.clipboard.write"
                assert port.calls[-1][0] == expected and "Result" in json.dumps(port.calls[-1][1]), port.calls[-1]
                port.dispose(session)
            assert len(seen) == len(SELECTION_COMMANDS), "one request each"


def test_gemini_selection_options(data):
    with gemini(lambda _: says("ok")) as (origin, seen, _):
        with gem(data, origin, {"host.selection.read": "text"}) as port:
            session, _ = port.open("translate", preferences={**PREFS, "prompt": "Mine"}, arguments={"TranslateLanguage": "Kazakh"})
            until(port, session, finished)
            assert asked(seen[-1])[0] == "Translate this text into Kazakh. Mine", seen[-1]
            session, _ = port.open("askAboutSelectedText", preferences={**PREFS, "safetyThreshold": "BLOCK_NONE"},
                                   arguments={"query": "Why?"})
            until(port, session, finished)
            assert asked(seen[-1])[1] == [{"text": "Why?\n\ntext"}]
            assert {s["threshold"] for s in seen[-1]["body"]["safetySettings"]} == {"BLOCK_NONE"}
        with gem(data, origin, {"host.selection.read": RuntimeError("nothing selected")}) as port:
            session, view = port.open("grammar", preferences=PREFS)
            assert view["root"]["type"] == "Form" and "No text is selected" in json.dumps(view), view
            port.act(session, action(view, "Ask Gemini"), query="helo")
            view = until(port, session, finished)
            assert markdown(view) == "ok" and asked(seen[-1])[1] == [{"text": "helo"}]
            before = len(seen)
            session, view = port.open("summarize", preferences=PREFS)
            view = port.act(session, action(view, "Ask Gemini"), query="я" * 300_000)
            assert "too long" in markdown(view) and len(seen) == before, view


def test_gemini_screen_commands(data):
    shot = {"data": PNG, "mimeType": "image/png"}
    with gemini(lambda _: says("A window")) as (origin, seen, _):
        with gem(data, origin, {"host.screen.capture": shot}) as port:
            session, _ = port.open("askAboutScreen", preferences=PREFS, arguments={"query": "What is it?"})
            view = until(port, session, finished)
            assert markdown(view) == "A window"
            system, parts = asked(seen[-1])
            assert "screenshot" in system and parts[0]["inlineData"]["data"] == PNG and parts[1]["text"] == "What is it?"
            session, view = port.open("askAboutScreen", preferences=PREFS)
            assert "screenshot is attached" in json.dumps(view), view
            port.act(session, action(view, "Ask Gemini"), query="")
            until(port, session, finished)
            assert len(asked(seen[-1])[1]) == 1, "a picture alone is a valid question"
            session, view = port.open("askAboutSelectedScreen", preferences=PREFS)
            problem = "macOS could not take" if MAC else "cannot select a screen area"
            assert problem in markdown(view).replace("\\", ""), view
            private(port, seen)


@mac_only
def test_mac_gemini_selected_screen_area_and_cancel(data):
    draw = f"import base64\nopen(sys.argv[-1], 'wb').write(base64.b64decode({PNG!r}))"
    tools = FakeTools(data, screencapture=draw)
    with gemini(lambda _: says("A chart")) as (origin, seen, _):
        with Port(BINS, LANE, "raycast-gemini", data / "store", {}, origin, env=tools.env) as port:
            session, _ = port.open("askAboutSelectedScreen", preferences=PREFS, arguments={"query": "Explain"})
            assert markdown(until(port, session, finished)) == "A chart"
            assert tools.calls()[0][1:-1] == ["-i", "-x", "-t", "png"], tools.calls()
            assert asked(seen[0])[1][0]["inlineData"] == {"mimeType": "image/png", "data": PNG}, seen
            assert not Path(tools.calls()[0][-1]).exists(), "the picture must not stay behind"
            tools.put("screencapture", "")  # Escape leaves no file.
            _, reply = port.open("askAboutSelectedScreen", preferences=PREFS, arguments={"query": "Explain"})
            assert reply["mode"] == "no-view" and "cancelled" in reply["message"], reply
            assert len(seen) == 1, "nothing is sent after a cancel"


@windows_only
def test_gemini_selected_screen_area_and_cancel(data):
    image = {"displayId": "1", "mimeType": "image/png", "data": PNG, "width": 10, "height": 10}
    replies = [{"status": "captured", "images": [image]}, {"status": "cancelled", "images": []}]
    with gemini(lambda _: says("A chart")) as (origin, seen, _):
        with gem(data, origin, {"host.screen.capture": lambda _: replies.pop(0)}, CapturePort) as port:
            session, _ = port.open("askAboutSelectedScreen", preferences=PREFS, arguments={"query": "Explain"})
            view = until(port, session, finished)
            assert markdown(view) == "A chart" and port.calls[0][1]["target"] == "interactive-region", port.calls
            _, reply = port.open("askAboutSelectedScreen", preferences=PREFS, arguments={"query": "Explain"})
            assert reply["mode"] == "no-view" and "cancelled" in reply["message"], reply
            assert len(seen) == 1, "nothing is sent after a cancel"


def test_gemini_stop_ends_the_request_and_keeps_the_text(data):
    def endless(_):
        yield chunk("Half of it")
        for _ in range(400):
            time.sleep(0.05)
            yield {"candidates": [{}]}

    with gemini(endless) as (origin, _, gone):
        with gem(data, origin) as port:
            session, _ = port.open("askAI", preferences=PREFS, arguments={"query": "Long story"})
            view = until(port, session, lambda v: "Half" in markdown(v))
            view = port.act(session, action(view, "Stop"))
            assert finished(view) and "Half of it" in markdown(view) and "You stopped" in markdown(view), view
            assert gone.wait(10), "the connection is closed, so Google stops too"
            assert "Copy Answer" in button_titles(view)
            _, view = port.open("history", preferences=PREFS)
            assert "incomplete" in details(view)[0], view


def test_gemini_cut_stream_keeps_partial_text_and_recovers(data):
    answers = [[chunk("First half"), CUT], says("Whole answer")]
    with gemini(lambda _: answers.pop(0)) as (origin, _, _):
        with gem(data, origin) as port:
            session, _ = port.open("askAI", preferences=PREFS, arguments={"query": "Q"})
            view = until(port, session, finished)
            assert "First half" in markdown(view) and "Incomplete answer" in markdown(view), view
            assert view["actions"][0]["title"] == "Try Again", button_titles(view)
            port.act(session, action(view, "Try Again"))
            view = until(port, session, finished)
            assert markdown(view) == "Whole answer", view


def test_gemini_blocked_answers_say_why(data):
    answers = [[{"promptFeedback": {"blockReason": "SAFETY"}}], [chunk("Begin"), chunk(None, "SAFETY")]]
    with gemini(lambda _: answers.pop(0)) as (origin, _, _):
        with gem(data, origin, {"host.settings.open": True}) as port:
            session, _ = port.open("askAI", preferences=PREFS, arguments={"query": "Q"})
            view = until(port, session, finished)
            assert "did not answer" in markdown(view) and "blocked" in markdown(view), view
            assert "Copy Answer" not in button_titles(view)
            port.act(session, action(view, "Ask Again"))
            view = until(port, session, finished)
            assert "Begin" in markdown(view) and "blocked" in markdown(view), view
            port.act(session, action(view, "Open Settings"))
            assert port.calls[-1][0] == "host.settings.open"


def test_gemini_errors_recover_and_never_show_the_key(data):
    def problem(code, message):
        return code, {"error": {"code": code, "message": message}}

    answers = [problem(400, f"API key not valid: {KEY}"), problem(404, "no model"), problem(429, "quota"),
               problem(500, "oops"), (200, "not events"), says("Fine")]
    expected = ["rejected the API key", "another default model", "rate limit", "having problems", "ended before"]
    with gemini(lambda _: answers.pop(0)) as (origin, seen, _):
        with gem(data, origin) as port:
            session, _ = port.open("askAI", preferences=PREFS, arguments={"query": "Q"})
            for text in expected:
                view = until(port, session, finished)
                assert text in markdown(view).replace("\\", ""), (text, view)
                assert KEY not in json.dumps(view), view
                port.act(session, action(view, "Ask Again" if "Ask Again" in button_titles(view) else "Try Again"))
            assert markdown(until(port, session, finished)) == "Fine"
            private(port, seen)


def test_gemini_needs_a_key(data):
    with gemini(lambda _: says("x")) as (origin, seen, _):
        with gem(data, origin, {"host.settings.open": True}) as port:
            for command in ["askAI", "aiChat", "setDefaultModel", "summarize", "askAboutScreen"]:
                session, view = port.open(command, preferences={"apiKey": " "}, arguments={"query": "Q"})
                assert "needs an API key" in markdown(view), (command, view)
                port.act(session, action(view, "Open Settings"))
            assert not seen and len(port.calls) == 5, port.calls


# ---- Gemini: history, models, chat

def test_gemini_history_copies_and_clears_once_confirmed(data):
    answers = [says("One"), says("Two " + "x" * 20_000)]
    confirm = [{"response": 0}, {"response": 1}]
    effects = {"host.clipboard.write": True, "host.dialog.confirm": lambda _: confirm.pop(0)}
    with gemini(lambda _: answers.pop(0)) as (origin, _, _):
        with gem(data, origin, effects) as port:
            session, view = port.open("history", preferences=PREFS)
            assert "No answers yet" in empty(view)["title"]
            for query in ["first", "second"]:
                other, _ = port.open("askAI", preferences=PREFS, arguments={"query": query})
                until(port, other, finished)
            view = port.refresh(session)
            assert titles(view) == ["second", "first"], titles(view)
            port.act(session, action(view, "Copy Prompt", items(view)[1]))
            assert "first" in json.dumps(port.calls[-1]), port.calls
            full = port.act(session, action(view, "Show Full Answer", items(view)[0]))
            assert len(markdown(full)) > 20_000, "the full answer is not cut"
            view = port.act(session, back(full))
            port.act(session, action(view, "Clear History"))
            view = port.refresh(session)
            assert len(titles(view)) == 2, "cancelled"
            view = port.act(session, action(view, "Clear History"))
            assert "No answers yet" in empty(view)["title"] and not confirm, view


def model(name, title, method="generateContent"):
    return {"name": f"models/{name}", "displayName": title, "supportedGenerationMethods": [method]}


def test_gemini_default_model_is_used_everywhere(data):
    pages = [{"models": [model("gemini-3.8-flash", "Flash 3.8"), model("embed", "Embed", "embedContent")], "nextPageToken": "n&1"},
             {"models": [model("gemini-3.5-flash-lite", "Flash Lite")]}]
    failing = [True]

    def answer(call):
        if "/models?" in call["path"]:
            if failing[0]:
                return 503, {}
            query = parse_qs(urlsplit(call["path"]).query)
            return 200, pages[1 if query.get("pageToken") == ["n&1"] else 0]
        return says("ok")

    with gemini(answer) as (origin, seen, _):
        with gem(data, origin) as port:
            session, view = port.open("setDefaultModel", preferences=PREFS)
            assert "Could not load the models" in markdown(view), view
            failing[0] = False
            view = port.act(session, action(view, "Try Again"))
            assert titles(view) == ["Flash 3.8", "Flash Lite"], titles(view)
            assert items(view)[1]["accessories"] == [{"text": "Current"}]
            view = port.act(session, action(view, "Set as Default", items(view)[0]))
            assert items(view)[0]["accessories"] == [{"text": "Current"}], view
            other, _ = port.open("askAI", preferences=PREFS, arguments={"query": "Q"})
            view = until(port, other, finished)
            assert "/models/gemini-3.8-flash:" in seen[-1]["path"], seen[-1]["path"]
            assert "gemini-3.8-flash" in view["root"]["props"]["navigationTitle"]
            private(port, seen)


def chat_server(gate=None):
    def answer(call):
        if ":generateContent" in call["path"]:
            return 200, chunk('"Greeting"', "STOP")
        text = asked(call)[1][0]["text"]
        if text == "wait" and gate:
            return [chunk("Beginning"), gate, chunk(" end"), chunk("", "STOP")]
        return says(f"Reply to {text}")
    return answer


def test_gemini_chat_keeps_context_names_and_models(data):
    copied = []
    effects = {"host.clipboard.write": lambda p: copied.append(json.dumps(p, ensure_ascii=False)) or True}
    models = {"models": [model("gemini-3.8-flash", "Flash 3.8")]}
    server = chat_server()
    with gemini(lambda c: (200, models) if "/models?" in c["path"] else server(c)) as (origin, seen, _):
        with gem(data, origin, effects) as port:
            session, view = port.open("aiChat", preferences={**PREFS, "prompt": "Be kind"})
            assert "Start a conversation" in empty(view)["title"]
            view = port.search(session, "Привет 👋")
            port.act(session, action(view, "Send to Gemini"))
            view = until(port, session, lambda v: "Greeting" in v["root"]["props"]["navigationTitle"])
            assert titles(view) == ["Привет 👋"] and "Reply to Привет" in details(view)[0], view
            assert asked(seen[0])[0] == "Be kind"

            # The app cannot empty the search bar: the same text again opens a form.
            form = port.act(session, action(view, "Send to Gemini"))
            assert form["root"]["type"] == "Form" and len(streams(seen)) == 1, form
            port.act(session, action(form, "Send to Gemini"), **{field(form, "message")["id"]: "Second"})
            view = until(port, session, finished)
            assert titles(view) == ["Second", "Привет 👋"], titles(view)
            contents = streams(seen)[1]["body"]["contents"]
            assert [c["role"] for c in contents] == ["user", "model", "user"], contents
            assert contents[1]["parts"][0]["text"] == "Reply to Привет 👋"

            picker = port.act(session, action(view, "Choose Model"))
            view = port.act(session, action(picker, "Use in This Chat"))
            assert "gemini-3.8-flash" in view["root"]["props"]["navigationTitle"], view
            port.act(session, action(view, "Copy Whole Chat"))
            assert copied[-1].index("Привет") < copied[-1].index("Second"), copied
            port.act(session, action(view, "Copy Answer", items(view)[0]))
            assert "Reply to Second" in copied[-1]
            private(port, seen)


def test_gemini_chats_switch_and_delete(data):
    confirm = [{"response": 0}, {"response": 1}]
    with gemini(chat_server()) as (origin, _, _):
        with gem(data, origin, {"host.dialog.confirm": lambda _: confirm.pop(0)}) as port:
            session, view = port.open("aiChat", preferences=PREFS)
            view = port.act(session, action(view, "New Chat"))
            assert len(options(view)) == 1, "an empty chat is used again"
            view = port.search(session, "one")
            port.act(session, action(view, "Send to Gemini"))
            view = until(port, session, lambda v: "Greeting" in v["root"]["props"]["navigationTitle"])
            view = port.act(session, action(view, "New Chat"))
            assert len(options(view)) == 2 and not titles(view), view
            view = port.act(session, action(view, "Next Chat"))
            assert titles(view) == ["one"], view
            view = port.act(session, action(view, "Previous Chat"))
            assert not titles(view), view
            view = port.act(session, dropdown(view)["props"]["actionId"], value=options(view)[1])
            assert titles(view) == ["one"], view
            port.act(session, action(view, "Delete Chat"))
            view = port.refresh(session)
            assert titles(view) == ["one"], "cancelled"
            view = port.act(session, action(view, "Delete Chat"))
            assert len(options(view)) == 1 and not titles(view), view
            view = port.act(session, dropdown(view)["props"]["actionId"], value="gone")
            assert view["mode"] == "view" and len(options(view)) == 1


def test_gemini_chat_stop_interrupt_and_retry(data):
    gate = Event()
    with gemini(chat_server(gate)) as (origin, seen, _):
        with gem(data, origin) as port:
            session, view = port.open("aiChat", preferences=PREFS)
            view = port.search(session, "wait")
            port.act(session, action(view, "Send to Gemini"))
            view = until(port, session, lambda v: "Beginning" in details(v)[0])
            busy = port.search(session, "impatient")
            reply = port.act(session, action(busy, "Send to Gemini"))
            assert "still answering" in reply["message"], reply
            view = port.act(session, action(view, "Stop"))
            assert "Beginning" in details(view)[0] and "You stopped" in details(view)[0], view
            port.act(session, action(view, "Ask Again"))
            until(port, session, lambda v: "Beginning" in details(v)[0])
            port.dispose(session)  # closed during the answer
            session, view = port.open("aiChat", preferences=PREFS)
            assert "Beginning" in details(view)[0] and "interrupted" in details(view)[0], view
            gate.set()
            view = port.act(session, view["actions"][0]["id"] if view["actions"][0]["title"] == "Ask Again" else action(view, "Ask Again"))
            view = until(port, session, finished)
            assert titles(view) == ["wait"] and "Beginning end" in details(view)[0], view
            assert len(streams(seen)) == 3
            private(port, seen)


def test_gemini_chat_failure_recovers(data):
    answers = [(503, {}), says("Better")]
    with gemini(lambda c: (200, chunk("Name")) if ":generateContent" in c["path"] else answers.pop(0)) as (origin, _, _):
        with gem(data, origin) as port:
            session, view = port.open("aiChat", preferences=PREFS)
            view = port.search(session, "Q")
            port.act(session, action(view, "Send to Gemini"))
            view = until(port, session, finished)
            assert "overloaded" in details(view)[0], view
            assert items(view)[0]["actionIds"][0] == action(view, "Ask Again"), "retry comes first"
            port.act(session, action(view, "Ask Again"))
            view = until(port, session, finished)
            assert "Better" in details(view)[0] and "overloaded" not in details(view)[0], view


def test_gemini_answer_continues_as_a_chat(data):
    with gemini(chat_server()) as (origin, seen, _):
        with gem(data, origin, {"host.window.launchCommand": True}) as port:
            session, _ = port.open("askAI", preferences=PREFS, arguments={"query": "Start"})
            view = until(port, session, finished)
            port.act(session, action(view, "Continue in Chat"))
            launched = port.calls[-1][1]
            assert launched["commandName"] == "aiChat", launched
            chat = str(uuid4())
            view = port.request("session.open", sessionId=chat, commandName="aiChat", argumentValues={},
                                preferences=PREFS, launchContext=launched["launchContext"])
            assert titles(view) == ["Start"] and "Reply to Start" in details(view)[0], view
            view = port.search(chat, "More")
            port.act(chat, action(view, "Send to Gemini"))
            until(port, chat, lambda v: finished(v) and len(titles(v)) == 2)
            assert len(streams(seen)[-1]["body"]["contents"]) == 3


# ---- T3 Chat

def test_t3_chat_opens_the_question(data):
    with Port(BINS, LANE, "t3-chat", data, {"host.shell.open": True}) as port:
        _, reply = port.open("ask-t3-chat", preferences={"model": "gemini-3-pro"},
                             arguments={"query": "a&b #1 привет", "search": "true"})
        assert reply["mode"] == "no-view" and "Opened" in reply["message"], reply
        url = urlsplit(port.calls[0][1]["target"])
        assert (url.netloc, url.path, url.fragment) == ("t3.chat", "/new", ""), url
        assert parse_qs(url.query) == {"q": ["a&b #1 привет"], "model": ["gemini-3-pro"], "search": ["true"]}
        port.open("ask-t3-chat", arguments={"query": "я" * 3000}, error="too long")
        port.open("ask-t3-chat", arguments={"query": " "}, error="Type a question")
        assert len(port.calls) == 1, port.calls


# ---- LLM Stats

def llm(data, origin, effects=None):
    return Port(BINS, LANE, "llm-stats", data, effects or {"host.shell.open": True}, origin)


def arena_rows(count, start=0):
    return {"leaderboard": [{"variant_id": f"v{i}", "model_id": f"m{i}", "model_name": f"Model {i}", "organization": "Org",
                             "conservative_rating": 30 - i / 10, "win_rate": 51.2} for i in range(start, start + count)]}


def test_llm_arenas_page_switch_and_recover(data):
    failing = [True]

    def routes(_, host, path, query, *__):
        assert host == "api.zeroeval.com"
        if failing[0]:
            return 503, "down"
        offset = int(parse_qs(query)["offset"][0])
        if path == "/stock-arena/leaderboard":
            return 200, {"leaderboard": [{"model_id": "g", "model_name": "Trader", "organization": "x", "percent_gain": 4.78, "total_trades": 54}]}
        if path == "/magia/arenas/chat-arena/leaderboard":
            return 200, {"leaderboard": []}
        assert path == "/magia/arenas/text-to-website/leaderboard", path
        return 200, arena_rows(50 if offset == 0 else 3, offset)

    with web(routes) as (origin, _):
        with llm(data, origin) as port:
            session, view = port.open("llm-arenas")
            assert "Could not load" in empty(view)["title"] and options(view), "the arena can still be changed"
            failing[0] = False
            view = port.act(session, action(view, "Refresh"))
            assert titles(view)[0] == "1. Model 0" and len(titles(view)) == 50
            assert items(view)[0]["accessories"] == [{"text": "51% wins"}, {"text": "30"}], items(view)[0]
            view = port.request("session.call", sessionId=session, operation="extension:load-more", payload={})
            assert len(titles(view)) == 53 and not view["root"]["props"]["pagination"]["hasMore"]
            port.act(session, action(view, "Open on LLM Stats", items(view)[0]))
            assert port.calls[-1][1]["target"] == "https://llm-stats.com/models/m0"
            pick = dropdown(view)["props"]["actionId"]
            view = port.act(session, pick, value="chat-arena")
            assert "no results yet" in empty(view)["title"]
            view = port.act(session, dropdown(view)["props"]["actionId"], value="stock-arena")
            assert items(view)[0]["accessories"] == [{"text": "54 trades"}, {"text": "+4.78%"}], view
            port.act(session, action(view, "Open This Arena"))
            assert port.calls[-1][1]["target"] == "https://llm-stats.com/arenas/trading-arena"
            _, view = port.open("llm-arenas")
            assert dropdown(view)["props"]["value"] == "stock-arena", "the choice is remembered"


def test_llm_benchmarks_search_and_category(data):
    def bench(name, *models):
        return {"benchmark_id": name.lower(), "name": name, "max_score": 1.0, "top_models": [
            {"rank": i + 1, "model_id": m.lower(), "model_name": m, "organization_name": "Org", "benchmark_score": 0.677} for i, m in enumerate(models)]}

    failing = [True]

    def routes(_, __, path, *___):
        if path == "/leaderboard/categories":
            return 200, [{"category_id": "general", "name": "General"}, {"category_id": "math", "name": "Math"}]
        if failing[0]:
            return 200, "not json"
        if path == "/leaderboard/categories/math/benchmarks":
            return 200, {"benchmarks": [bench("AIME", "Zeta")]}
        return 200, {"benchmarks": [bench("Empty"), *(bench(f"Bench{i}", "Alpha", "Beta") for i in range(25))]}

    with web(routes) as (origin, _):
        with llm(data, origin) as port:
            session, view = port.open("llm-benchmarks")
            assert "Could not load" in empty(view)["title"], view
            failing[0] = False
            view = port.act(session, action(view, "Refresh"))
            assert titles(view, "List.Section")[0] == "Bench0" and len(titles(view, "List.Section")) == 20
            assert titles(view)[0] == "1. Alpha" and items(view)[0]["accessories"] == [{"text": "67.7%"}], items(view)[0]
            view = port.search(session, "bench24")
            assert titles(view, "List.Section") == ["Bench24"], "search reaches later pages"
            view = port.search(session, "nothing")
            assert "No benchmark results" in empty(view)["title"]
            view = port.search(session, "")
            view = port.act(session, dropdown(view)["props"]["actionId"], value="math")
            assert titles(view) == ["1. Zeta"], view
            port.act(session, action(view, "Open Benchmark"))
            assert port.calls[-1][1]["target"] == "https://llm-stats.com/benchmarks/aime"


def test_llm_models_sort_details_and_compare(data):
    models = [{"model_id": f"m{i}", "name": f"Model {i:03}", "organization": "Org", "params": i * 1e9} for i in range(1, 151)]
    models.append({"model_id": "dear", "name": "Dear <b>", "organization": "Shop", "input_price": 12.5})
    detail = {"name": "Dear", "description": "![x](https://a.b/c)", "organization": {"name": "Shop"}, "license": {"name": "MIT"},
              "benchmarks": [{"name": "Math", "score": 0.5, "max_score": 1.0}], "sources": {"repo": "javascript:x", "paper": "https://example.com/p"},
              "providers": [{"pricing": {"input_per_million": 12.5}, "limits": {"max_input_tokens": 128000},
                             "modalities": {"input": {"text": True, "video": False}}}]}
    broken = [404]

    def routes(_, __, path, *___):
        if path == "/leaderboard/models/full":
            return 200, models
        assert path == "/leaderboard/models/dear", path
        return (broken.pop(), {"detail": "no"}) if broken else (200, detail)

    with web(routes) as (origin, _):
        with llm(data, origin) as port:
            session, view = port.open("llm-models")
            assert titles(view)[0] == "Model 150" and len(titles(view)) == 100
            assert items(view)[0]["accessories"] == [{"text": "150B parameters"}]
            view = port.act(session, dropdown(view)["props"]["actionId"], value="input-price")
            assert titles(view)[0] == "Dear <b>" and items(view)[0]["accessories"] == [{"text": "$12.5 / 1M"}], items(view)[0]
            page = port.act(session, action(view, "Show Details", items(view)[0]))
            assert "Could not load" in markdown(page) and back(page), page
            page = port.act(session, action(page, "Refresh"))
            assert "![x]" not in markdown(page) and "**Math**" in markdown(page), markdown(page)
            facts = {p["title"]: p["text"] for p in items(page, "Detail.Metadata.Label")}
            assert facts["Context Window"] == "128K tokens" and facts["Input"] == "text" and facts["License"] == "MIT", facts
            assert [p["title"] for p in items(page, "Detail.Metadata.Link")] == ["Paper"], "unsafe links are left out"
            other = port.act(session, action(page, "Compare With…"))
            other = port.search(session, "model 007")
            assert titles(other) == ["Model 007"], titles(other)
            port.act(session, action(other, "Open Comparison"))
            assert port.calls[-1][1]["target"] == "https://llm-stats.com/models/compare/dear-vs-m7"
            page = port.act(session, back(other))
            assert "**Math**" in markdown(page), page
            view = port.act(session, back(page))
            assert titles(view)[0] == "Dear <b>", view


# ---- Supermemory

PROJECTS = {"projects": [{"id": "1", "name": "Работа", "containerTag": "sm_work", "description": "Notes"}]}


def memory_port(data, origin, effects=None):
    return Port(BINS, LANE, "supermemory", data, effects or {}, origin)


def test_supermemory_adds_once_and_keeps_text_on_failure(data):
    answers = [(500, "down"), (200, {"id": "n"})]

    def routes(method, host, path, _, headers, body):
        assert host == "api.supermemory.ai" and {k.lower(): v for k, v in headers.items()}["authorization"] == f"Bearer {KEY}"
        return (200, PROJECTS) if path == "/v3/projects" else answers.pop(0)

    with web(routes) as (origin, seen):
        with memory_port(data, origin) as port:
            session, form = port.open("add-memory", preferences=PREFS)
            content = field(form, "content")["id"]
            reply = port.act(session, action(form, "Add Memory"), **{content: " ", "project": ""})
            assert "Enter some content" in reply["message"], reply
            values = {content: "Заметка 👋", "project": "sm_work"}
            reply = port.act(session, action(form, "Add Memory"), **values)
            assert "Not saved" in reply["message"], "the form stays"
            view = port.act(session, action(form, "Add Memory"), **values)
            assert view["effects"][0]["title"] == "Memory added" and field(view, "content")["id"] != content, view
            assert field(view, "project")["value"] == "sm_work"
            port.act(session, action(form, "Add Memory"), **values)  # a second click on the old form
            posts = [json.loads(c[5]) for c in seen if c[0] == "POST"]
            assert posts == [{"content": "Заметка 👋", "containerTag": "sm_work"}] * 2, posts
            assert all(KEY not in c[2] + c[3] for c in seen)
            private(port)


def test_supermemory_searches_filters_and_removes(data):
    result = {"documentId": "a/b", "title": "Trip *plan*", "chunks": ["Pack bags", {"content": "Buy tickets"}],
              "metadata": {"url": "https://example.com/trip"}, "score": 0.9, "createdAt": "2026-01-02T03:04:05Z"}
    fail = [(429, ""), (200, "nope")]
    confirm = [{"response": 0}, {"response": 1}]

    def routes(method, _, path, *__):
        if path == "/v3/projects":
            return 200, PROJECTS
        if method == "DELETE":
            return 204, b""
        return fail.pop(0) if fail else (200, {"results": [result, {"title": "no id"}]})

    effects = {"host.clipboard.write": True, "host.shell.open": True, "host.dialog.confirm": lambda _: confirm.pop(0)}
    with web(routes) as (origin, seen):
        with memory_port(data, origin, effects) as port:
            session, view = port.open("search-memories", preferences=PREFS)
            assert "Search your memories" in empty(view)["title"] and not [c for c in seen if c[0] == "POST"]
            view = port.search(session, "trip")
            assert "Could not search" in empty(view)["title"] and "rate limiting" in empty(view)["description"], view
            view = port.act(session, action(view, "Refresh"))
            assert "Could not search" in empty(view)["title"], view
            view = port.act(session, action(view, "Refresh"))
            assert titles(view) == ["Trip *plan*"] and items(view)[0]["accessories"][1] == {"text": "90%"}, view
            view = port.act(session, dropdown(view)["props"]["actionId"], value="sm_work")
            assert json.loads(seen[-1][5]) == {"q": "trip", "limit": 50, "containerTags": ["sm_work"]}, seen[-1]
            page = port.act(session, action(view, "View Details"))
            assert "Trip \\*plan\\*" in markdown(page) and "Buy tickets" in markdown(page), markdown(page)
            port.act(session, action(page, "Copy Content"))
            assert "Pack bags\\n\\nBuy tickets" in json.dumps(port.calls[-1]), port.calls[-1]
            port.act(session, action(page, "Open URL"))
            assert port.calls[-1][1]["target"] == "https://example.com/trip"
            view = port.act(session, back(page))
            port.act(session, action(view, "Remove Memory"))
            assert not [c for c in seen if c[0] == "DELETE"], "cancelled"
            view = port.act(session, action(view, "Remove Memory"))
            assert [c[2] for c in seen if c[0] == "DELETE"] == ["/v3/documents/a%2Fb"], seen
            assert not titles(view) and view["effects"][0]["title"] == "Memory removed", view


def test_supermemory_projects_create_and_recover(data):
    projects, failing = {"projects": []}, [True]

    def routes(method, _, path, __, ___, body):
        assert path == "/v3/projects"
        if failing[0]:
            return 503, ""
        if method == "POST":
            projects["projects"].append({"id": "2", "name": json.loads(body)["name"], "containerTag": "t"})
        return 200, projects

    with web(routes) as (origin, seen):
        with memory_port(data, origin) as port:
            session, view = port.open("search-projects", preferences=PREFS)
            assert "Could not load" in empty(view)["title"], view
            failing[0] = False
            view = port.act(session, action(view, "Refresh"))
            assert "No projects yet" in empty(view)["title"], view
            form = port.act(session, action(view, "Create Project"))
            name = field(form, "name")["id"]
            assert "Enter a name" in port.act(session, action(form, "Create Project"), **{name: ""})["message"]
            view = port.act(session, action(form, "Create Project"), **{name: "Дом"})
            assert titles(view) == ["Дом"], view
            port.act(session, action(form, "Create Project"), **{name: "Дом"})
            assert len([c for c in seen if c[0] == "POST"]) == 1, "created once"


def test_supermemory_key_screens(data):
    with web(lambda *_: (401, {"error": KEY})) as (origin, seen):
        with memory_port(data, origin, {"host.settings.open": True}) as port:
            for command in ["add-memory", "search-memories", "search-projects"]:
                session, view = port.open(command, preferences={"apiKey": ""})
                assert "needs an API key" in markdown(view), (command, view)
                port.act(session, action(view, "Open Settings"))
            assert not seen and len(port.calls) == 3
            for command in ["add-memory", "search-memories", "search-projects"]:
                _, view = port.open(command, preferences=PREFS)
                assert "rejected the API key" in markdown(view) and KEY not in json.dumps(view), (command, view)


# ---- Prompt Builder

def builder(data, effects=None):
    return Port(BINS, LANE, "prompt-builder", data, effects or {})


def fill(view, **values):
    return {field(view, name)["id"]: value for name, value in values.items()}


def test_prompt_builder_index_copies_previews_and_manages_templates(data):
    copied, confirm = [], [{"response": 0}, {"response": 1}, {"response": 1}]
    effects = {"host.clipboard.write": lambda p: copied.append(p) or True, "host.dialog.confirm": lambda _: confirm.pop(0)}
    with builder(data, effects) as port:
        session, view = port.open("index")
        view = port.act(session, action(view, "Copy Prompt"), **fill(view, task=" ", role="editor"))
        assert field(view, "task")["error"] and field(view, "role")["value"] == "editor" and not copied, view
        values = dict(role="editor", task="Исправь ```код``` 👋", format="under 1,000 words, JSON", tone="Formal", summary=True)
        port.act(session, action(view, "Copy Prompt"), **fill(view, **values))
        text = json.dumps(copied[0], ensure_ascii=False)
        assert "Исправь" in text and "- under 1,000 words\\n- JSON" in text and "Tone: formal" in text, text
        page = port.act(session, action(view, "Preview Prompt"), **fill(view, **values))
        assert markdown(page).startswith("````") and "Исправь" in markdown(page), markdown(page)
        view = port.act(session, back(page))
        assert field(view, "task")["value"] == values["task"] and field(view, "summary")["value"] is True, "nothing is lost"

        form = port.act(session, action(view, "Save as Template"), **fill(view, **values))
        form = port.act(session, action(form, "Save Template"), title=" ")
        assert field(form, "title")["error"], form
        view = port.act(session, action(form, "Save Template"), title="Fix")
        assert "Update Template" in button_titles(view), button_titles(view)
        form = port.act(session, action(view, "Save as Template"), **fill(view, task="Other"))
        form = port.act(session, action(form, "Save Template"), title="FIX")
        assert "Another template" in field(form, "title")["error"], form
        view = port.act(session, action(form, "Save Template"), title="Second")
        form = port.act(session, action(view, "Update Template"), **fill(view, task="Changed"))
        assert field(form, "title")["value"] == "Second"
        view = port.act(session, action(form, "Update Template"), title="Second")

        picker = field(view, "template")
        ids = {n["props"]["title"]: n["props"]["value"] for n in nodes(view["root"]) if n["type"] == "Form.Dropdown.Item"}
        view = port.act(session, picker["actionId"], value=ids["Fix"])
        assert field(view, "task")["value"] == values["task"] and field(view, "tone")["value"] == "Formal", view
        view = port.act(session, field(view, "template")["actionId"], value=ids["Second"])
        assert field(view, "task")["value"] == "Changed", view
        port.act(session, action(view, "Delete Template"))
        view = port.act(session, action(view, "Delete Template"))
        left = titles(view, "Form.Dropdown.Item")
        assert "Second" not in left and "Fix" in left, left
        view = port.act(session, action(view, "Delete All Templates"))
        assert "Fix" not in titles(view, "Form.Dropdown.Item") and not confirm, view


def save(port, title, **values):
    session, view = port.open("index")
    form = port.act(session, action(view, "Save as Template"), **fill(view, **values))
    port.act(session, action(form, "Save Template"), title=title)


def test_prompt_builder_export_then_import(data):
    target = data / "Мои файлы"
    target.mkdir()
    confirm = [{"response": 0}, {"response": 1}]
    with builder(data / "a", {"host.dialog.confirm": lambda _: confirm.pop(0)}) as port:
        _, view = port.open("export")
        assert "No templates to export" in markdown(view), view
        save(port, "Письмо", task="Write", sources=True)
        session, view = port.open("export")
        send = action(view, "Export Templates")
        for folder, name, said in [("", "", "full path"), (str(target / "none"), "", "does not exist"), (str(target), "../x", "plain file name")]:
            assert said in port.act(session, send, folder=folder, filename=name)["message"], said
        done = port.act(session, send, folder=str(target), filename="mine")
        assert "Templates exported" in markdown(done), done
        file = target / "mine.json"
        saved = json.loads(file.read_text(encoding="utf-8"))
        assert saved[0]["title"] == "Письмо" and saved[0]["sources"] is True and "id" not in saved[0], saved
        file.write_text("keep")
        view = port.act(session, action(done, "Export Again"))
        port.act(session, action(view, "Export Templates"), folder=str(target), filename="mine.json")
        assert file.read_text() == "keep", "not replaced without a yes"
        port.act(session, action(view, "Export Templates"), folder=str(target), filename="mine.json")
        assert json.loads(file.read_text(encoding="utf-8")) == saved and not confirm
        assert [p.name for p in target.iterdir()] == ["mine.json"], "no temporary files stay"

    saved += [{"title": "письмо", "task": "x"}, {"title": "Bad", "task": "x", "id": "1"}]
    file.write_text("\ufeff" + json.dumps(saved), encoding="utf-8")
    broken, wrong = target / "broken.json", target / "wrong.json"
    broken.write_text("{")
    wrong.write_text('[{"title": 1}]')
    with builder(data / "b") as port:
        session, view = port.open("import")
        send = action(view, "Import Templates")
        assert "Choose a file" in port.act(session, send, file=[])["message"]
        assert "not valid JSON" in port.act(session, send, file=[str(broken)])["message"]
        assert "no valid templates" in port.act(session, send, file=[str(wrong)])["message"]
        done = port.act(session, send, file=[str(file)])
        assert "2 of 3 added" in markdown(done), done
        _, view = port.open("index")
        names = titles(view, "Form.Dropdown.Item")
        assert "Письмо" in names and "письмо (1)" in names and "Bad" not in names, names


if __name__ == "__main__":
    run(globals())
