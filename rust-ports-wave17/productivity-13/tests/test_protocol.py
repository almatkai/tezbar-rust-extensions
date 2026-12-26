"""Protocol tests for the productivity-13 lane. Run through tools/remote.py.

Nothing real is touched. All folders are temporary, every request goes to a local server, no sound
output is opened, and the trash and the Windows terminal are stand-ins inside the test folder."""
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import io
import json
from pathlib import Path
import re
import sys
from threading import Event, Thread
import time
import zipfile

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
import harness  # noqa: E402
from harness import MAC, Port, action, items, nodes, run, titles  # noqa: E402

BINS = sys.argv[1]
KEY = "sk-TESTKEY0123456789"
YES = {"response": 1}
SSE = {"Content-Type": "text/event-stream"}
NAMES = {"open": "host.shell.open", "copy": "host.clipboard.write", "read": "host.clipboard.read", "files": "host.clipboard.writeFiles",
         "select": "host.selection.read", "settings": "host.settings.open", "confirm": "host.dialog.confirm", "using": "host.shell.openWithApp",
         "reveal": "host.shell.reveal", "apps": "host.apps.list", "tray": "host.tray.set", "untray": "host.tray.remove",
         "retain": "host.background.retain", "release": "host.background.release"}


# ---- Helpers

def web(routes):
    """The fixture server. `routes` gets the address without a scheme, the query, lower-case
    headers and JSON where the body is JSON."""
    def call(method, host, path, query, headers, body):
        try:
            body = json.loads(body)
        except ValueError:
            pass
        return routes(method, host + path, query, {k.lower(): v for k, v in headers.items()}, body)
    return harness.web(call)


def port_of(slug, data, origin=None, env=None, **effects):
    home = Path(data) / "home"
    home.mkdir(parents=True, exist_ok=True)
    clean = {"HOME": str(home), "USERPROFILE": str(home), "PATH": str(Path(data) / "no programs"),
             "TEZBAR_PORT_FIXTURE_TOOLS": str(Path(data) / "no tools"), "TEZBAR_PORT_FIXTURE_DOWNLOADS": str(Path(data) / "no downloads")}
    known = {NAMES[name]: effect for name, effect in effects.items()}
    return Port(BINS, LANE, slug, Path(data) / "data", known, origin or "http://127.0.0.1:9", clean | (env or {}))


def said(reply):
    return " ".join([reply.get("message") or "", *[e.get("title") or "" for e in reply.get("effects") or []]])


def dumps(value):
    return json.dumps(value, ensure_ascii=False)


def markdown(view):
    """The text of a page without the backslashes that keep it plain."""
    return view["root"]["props"]["markdown"].replace("\\", "")


def buttons(view, item=None):
    ids = (item or view["root"]["props"])["actionIds"]
    return [next(a["title"] for a in view["actions"] if a["id"] == i) for i in ids]


def row(view, title, kind="List.Item"):
    return next(props for props in items(view, kind) if props["title"] == title)


def aside(view, title):
    node = next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == title)
    return node["children"][0]["props"]["markdown"].replace("\\", "")


def notes(item):
    return [a["text"] for a in item["accessories"]]


def empty(view, kind="List"):
    return items(view, kind + ".EmptyView")[0]["title"]


def do(port, session, view, label, title=None, error=None):
    """Runs the action `label`, of the row `title` if one is given."""
    return port.act(session, action(view, label, row(view, title) if title else None), error=error)


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def fields(view):
    """The form fields by their name without the number behind it."""
    found = [n["props"] for n in nodes(view["root"]) if n["type"].startswith("Form.") and n["props"].get("id")]
    return {(p["id"].rsplit("-", 1)[0] if p["id"][-1].isdigit() else p["id"]): p for p in found}


def remarks(view):
    return {p["title"]: p["text"] for p in items(view, "Form.Description")}


def submit(port, session, view, button, /, error=None, **changes):
    """Sends a form as the app does: the values it shows, with changes."""
    known = fields(view)
    assert set(changes) <= set(known), (set(changes), set(known))
    values = {name: changes.get(name, p.get("defaultValue", "")) for name, p in known.items()}
    return port.act(session, action(view, button), error=error, **{known[name]["id"]: value for name, value in values.items()})


def type_in(port, session, field, text):
    """A field that reports its changes sends only its own value."""
    return port.request("session.call", sessionId=session, operation="extension:invoke-action",
                        payload={"actionId": field["actionId"], "formValues": {"value": text}})


def choose(port, session, view, value):
    return port.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value=value)


def choices(view):
    return [n["props"]["value"] for n in view["root"]["props"]["searchBarAccessory"]["children"]]


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def calls(port, name):
    return [params for method, params in port.calls if method == NAMES[name]]


def copied(port):
    return calls(port, "copy")[-1]["text"]


def until(port, session, check, seconds=30):
    """Redraws like the app does after `invalidate`, until the view satisfies `check`."""
    end = time.monotonic() + seconds
    while True:
        view = port.refresh(session)
        if view.get("mode") == "view" and check(view):
            return view
        assert time.monotonic() < end, f"Never reached: {dumps(view)[:1500]}"
        time.sleep(0.05)


def ready(view):
    return not view["root"]["props"].get("isLoading")


def finished(title):
    return lambda view: ready(view) and title in titles(view)


def eventually(check, seconds=20):
    end = time.monotonic() + seconds
    while not check():
        assert time.monotonic() < end, "it never happened"
        time.sleep(0.05)


def stored(port):
    return b"".join(path.read_bytes() for path in port.data.rglob("*") if path.is_file())


def damage(port, store):
    file = port.data / store / "storage.json"
    file.parent.mkdir(parents=True, exist_ok=True)
    file.write_text('{"items": 5', encoding="utf-8")
    return file


def event(piece, end=None):
    delta = {"content": piece} if isinstance(piece, str) else piece
    return f"data: {json.dumps({'choices': [{'delta': delta, 'finish_reason': end}]})}\n\n"


def sse(*pieces, end="stop"):
    """An answer in pieces. Without an end the connection has dropped."""
    text = "".join(map(event, pieces))
    return 200, text + (event("", end) + "data: [DONE]\n\n" if end else ""), SSE


@contextmanager
def slow_answer(piece):
    """A server that sends one piece of an answer and then nothing until the test is over."""
    over = Event()

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            self.send_response(503)
            self.end_headers()

        def do_POST(self):
            self.rfile.read(int(self.headers["Content-Length"]))
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            self.wfile.write(event(piece).encode())
            self.wfile.flush()
            over.wait(60)

        def log_message(self, *_):
            pass
    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    server.daemon_threads = True
    server.handle_error = lambda *_: None
    Thread(target=server.serve_forever, daemon=True).start()
    try:
        yield f"http://127.0.0.1:{server.server_port}"
    finally:
        over.set()
        server.shutdown()
        server.server_close()


# ---- Kimi

KIMI = {"apiKey": KEY}
SERVICE = {"data": [{"id": "kimi-k3"}, {"id": "kimi-k2.6"}, {"id": "moonshot-v1-8k"}, {"id": "kimi-k3.2-flash"}]}


def kimi(answers, sent, gate=None):
    """The part of the Kimi API that is used."""
    def routes(method, url, query, headers, body):
        assert headers["authorization"] == f"Bearer {KEY}" and not query
        if (method, url) == ("GET", "api.moonshot.ai/v1/models"):
            return 200, SERVICE
        assert (method, url) == ("POST", "api.moonshot.ai/v1/chat/completions")
        sent.append(body)
        if gate:
            gate.wait(30)
        return answers.pop(0)
    return web(routes)


def test_kimi_answers_and_recovers(data):
    answers, sent, answer = [], [], {"response": 0}
    with kimi(answers, sent) as (origin, _), port_of("kimi", data, origin, copy=True, settings=True, confirm=lambda _: answer) as port:
        session, view = port.open("ask")
        assert buttons(view)[0] == "Open Settings" and "platform.kimi.ai" in markdown(view)
        do(port, session, view, "Open Settings")
        assert "characters it cannot have" in markdown(port.open("ask", preferences={"apiKey": "ключ"})[1])

        session, view = port.open("ask", preferences=KIMI)
        view = until(port, session, lambda view: "(kimi-k3)" in aside(view, "Ask Anything"))
        question = "Привет *мир* 👋"
        port.search(session, question)
        answers.append(sse({"reasoning_content": "Думаю"}, "**Да", "**\n![x](https://spy.example/a.png)"))
        view = do(port, session, view, "Get Answer")
        assert view["root"]["props"]["searchText"] == ""
        view = until(port, session, finished(question))
        assert aside(view, question).startswith("**Да**") and "![x](" not in dumps(view) and notes(row(view, question)) == ["#1"]
        asked = [{"role": "system", "content": "You are a useful assistant"}, {"role": "user", "content": question}]
        assert sent[-1] == {"model": "kimi-k3", "stream": True, "max_completion_tokens": 131072, "messages": asked}
        do(port, session, view, "Copy Answer", question)
        assert copied(port).startswith("**Да**")
        do(port, session, view, "Copy Question", question)
        assert copied(port) == question

        # Failures keep the question, and the next try works.
        view = port.search(session, "Ещё?")
        for reply, reason in [((401, {"error": {"message": f"Invalid {KEY}"}}), "did not accept"), ((403, {}), "may not use this"),
                              ((429, {"error": {"type": "exceeded_current_quota_error"}}), "no credit"), ((429, {}), "Kimi is busy"), ((500, "x"), "error 500"),
                              ((404, {}), "command Models"), ((400, {"error": {"message": f"bad {KEY}"}}), "bad [hidden]"), ((200, "no json"), "empty answer"),
                              ((302, "", {"Location": f"{origin}/spy.example/"}), "error 302"), (sse("half", end=None), "dropped")]:
            answers.append(reply)
            do(port, session, view, "Try Again" if "Failed" in dumps(view) else "Get Answer")
            view = until(port, session, finished("Ещё?"))
            assert reason in aside(view, "Ещё?") and KEY not in dumps(view), view
        assert "half" in aside(view, "Ещё?") and "half".encode() not in stored(port)
        view = do(port, session, view, "Edit Question", "Ещё?")
        assert view["root"]["props"]["searchText"] == "Ещё?" and titles(view) == [question]
        answers.append(sse("Конечно", end="length"))
        do(port, session, view, "Get Answer")
        view = until(port, session, finished("Ещё?"))
        assert titles(view) == ["Ещё?", question] and "token limit" in aside(view, "Ещё?")
        assert [message["role"] for message in sent[-1]["messages"]] == ["system", "user", "assistant", "user"]
        assert sent[-1]["messages"][2]["reasoning_content"] == "Думаю"

        # A new conversation, only after the question.
        assert do(port, session, view, "Start New Conversation", question)["mode"] == "unchanged"
        answer.update(YES)
        assert titles(do(port, session, view, "Start New Conversation", question)) == ["Ask Anything"]

        # Without streaming, from the form for long questions.
        session, view = port.open("ask", preferences={**KIMI, "useStream": False})
        form = do(port, session, view, "Full Text Input", "Ask Anything")
        submit(port, session, form, "Submit", error="Type a question")
        answers.append((200, {"choices": [{"message": {"content": "Вот"}, "finish_reason": "stop"}]}))
        submit(port, session, form, "Submit", question="Строка 1\nСтрока 2")
        view = until(port, session, finished("Строка 1 Строка 2"))
        assert "Вот" in aside(view, "Строка 1 Строка 2") and (sent[-1]["stream"], sent[-1]["messages"][-1]["content"]) == (False, "Строка 1\nСтрока 2")
        assert KEY.encode() not in stored(port)


def test_kimi_starts_as_the_settings_say(data):
    with kimi([], []) as (origin, _), port_of("kimi", data, origin, select={"text": " Выделено 👋 "}) as port:
        _, view = port.open("ask", preferences={**KIMI, "isAutoLoad": True})
        assert view["root"]["props"]["searchText"] == "Выделено 👋"
        session, form = port.open("ask", preferences={**KIMI, "isAutoLoad": True, "isAutoFullInput": True})
        assert fields(form)["question"]["defaultValue"] == "Выделено 👋" and titles(back(port, session, form)) == ["Ask Anything"]


def test_kimi_keeps_every_conversation(data):
    answers, sent, gate, answer = [], [], Event(), {"response": 0}
    gate.set()
    with kimi(answers, sent, gate) as (origin, _), port_of("kimi", data, origin, copy=True, confirm=lambda _: answer) as port:
        assert [empty(port.open(name)[1]) for name in ["saved", "history", "conversation"]] == ["No Saved Answers", "No History", "No Conversations"]
        session, view = port.open("ask", preferences=KIMI)
        port.search(session, "Кот?")
        answers.append(sse("Мяу"))
        do(port, session, view, "Get Answer")
        view = until(port, session, finished("Кот?"))
        assert "saved" in said(do(port, session, view, "Save Answer", "Кот?"))

        # Two windows go on with the same conversation at the same time.
        gate.clear()
        windows = []
        for question in ["Раз", "Два"]:
            window, view = port.open("conversation", preferences=KIMI)
            view = do(port, window, view, "Continue Ask", "Кот?")
            assert titles(view) == ["Кот?"]
            port.search(window, question)
            answers.append(sse("Ответ"))
            view = do(port, window, view, "Get Answer")
            assert "Thinking" in aside(view, question)
            port.search(window, "again")
            do(port, window, view, "Get Answer", error="still arriving")
            windows.append((window, question))
        eventually(lambda: len(sent) == 3)
        gate.set()
        for window, question in windows:
            until(port, window, finished(question))
        listed, view = port.open("conversation", preferences=KIMI)
        assert len(titles(view)) == 1
        view = do(port, listed, view, "Continue Ask")
        assert sorted(titles(view)) == ["Два", "Кот?", "Раз"]
        view = back(port, listed, view)

        # Pin, search and remove.
        title = titles(view)[0]
        assert "Unpin Conversation" in buttons(do(port, listed, view, "Pin Conversation", title), items(port.search(listed, ""))[0])
        assert titles(port.search(listed, "МЯУ")) == [title] and empty(port.search(listed, "zzz")) == "No Matches"
        view = port.search(listed, "")
        assert do(port, listed, view, "Remove", title)["mode"] == "unchanged"
        answer.update(YES)
        assert empty(do(port, listed, view, "Remove", title)) == "No Conversations"
        listed, view = port.open("history")
        assert sorted(titles(view)) == ["Два", "Кот?", "Раз"] and "Мяу" in aside(view, "Кот?")
        assert sorted(titles(do(port, listed, view, "Remove", "Раз"))) == ["Два", "Кот?"]
        assert empty(do(port, listed, view, "Clear History")) == "No History"
        listed, view = port.open("saved")
        do(port, listed, view, "Copy Answer", "Кот?")
        assert copied(port) == "Мяу" and empty(do(port, listed, view, "Unsave", "Кот?")) == "No Saved Answers"

        # A damaged file is never overwritten.
        file = damage(port, "conversations")
        session, view = port.open("ask", preferences=KIMI)
        assert "damaged" in markdown(view) and file.read_text() == '{"items": 5'
        view = do(port, session, view, "Put the File Aside and Start Over")
        assert titles(view) == ["Ask Anything"] and [path.read_text() for path in file.parent.glob("damaged-*.json")] == ['{"items": 5']


def test_kimi_can_be_stopped(data):
    with slow_answer("Начало") as origin, port_of("kimi", data, origin) as port:
        session, view = port.open("ask", preferences=KIMI)
        port.search(session, "Долго?")
        do(port, session, view, "Get Answer")
        view = until(port, session, lambda view: "Начало" in aside(view, "Долго?"))
        assert buttons(view, row(view, "Долго?")) == ["Stop"]
        view = do(port, session, view, "Stop", "Долго?")
        assert ready(view) and notes(row(view, "Долго?")) == ["#1"] and "*Stopped*" in aside(view, "Долго?")
        port.search(session, "Закрыть")
        do(port, session, view, "Get Answer")
        until(port, session, lambda view: "Закрыть" in titles(view) and "Начало" in aside(view, "Закрыть"))
        port.dispose(session)
        _, view = port.open("history")
        assert titles(view) == ["Закрыть", "Долго?"] and "Начало" in aside(view, "Закрыть")


def test_kimi_models_are_managed(data):
    sent, answer = [], {"response": 0}
    service, library = [(503, "")], [(500, ""), (200, 'act,prompt\n"Поэт, старый","Пиши ""стихи"""\n')]

    def routes(method, url, query, headers, body):
        if url.startswith("gist.githubusercontent.com/"):
            assert "authorization" not in headers
            return library.pop(0)
        assert headers["authorization"] == f"Bearer {KEY}"
        if method == "GET":
            return service[0]
        sent.append(body)
        return sse("Хорошо")
    with web(routes) as (origin, _), port_of("kimi", data, origin, confirm=lambda _: answer) as port:
        session, view = port.open("model")
        assert titles(view) == ["Default Model"] and "Remove" not in buttons(view, row(view, "Default Model"))
        do(port, session, view, "Refresh Models", "Default Model", error="Add your Kimi API key")
        session, view = port.open("model", preferences=KIMI)
        do(port, session, view, "Refresh Models", "Default Model", error="error 503")
        service[0] = (200, SERVICE)
        assert "2 models" in said(do(port, session, view, "Refresh Models", "Default Model"))

        form = do(port, session, view, "Create Model", "Default Model")
        offered = [n["props"]["value"] for n in nodes(form["root"]) if n["type"] == "Form.Dropdown.Item"]
        assert offered == ["kimi-k3", "kimi-k3.2-flash"], "no retired models"
        for reason, change in [("Give the model a name", {"name": " "}), ("whole number", {"tokens": "много"}), ("whole number", {"tokens": "9999999"})]:
            submit(port, session, form, "Save Model", error=reason, **change)
        view = submit(port, session, form, "Show Prompt Library", name="Поэт", tokens="2 000", option="kimi-k3.2-flash")
        assert empty(view) == "The Prompt Library Could Not Be Loaded"
        view = do(port, session, view, "Try Again")
        assert titles(view) == ["Поэт, старый"] and empty(port.search(session, "zzz")) == "No Matching Prompts"
        view = port.search(session, "")
        form = do(port, session, view, "Use This Prompt")
        assert [fields(form)[name]["defaultValue"] for name in ["prompt", "name", "option"]] == ['Пиши "стихи"', "Поэт", "kimi-k3.2-flash"]
        view = submit(port, session, form, "Save Model", pinned=True)
        assert "saved" in said(view) and "Unpin Model" in buttons(view, row(view, "Поэт"))
        view = do(port, session, view, "Unpin Model", "Поэт")
        assert "Pin Model" in buttons(view, row(view, "Поэт")) and empty(port.search(session, "zzz")) == "No Matching Models"
        view = port.search(session, "")

        asked, now = port.open("ask", preferences=KIMI)
        choose(port, asked, now, next(value for value in choices(now) if value != "default"))
        port.search(asked, "Стих")
        do(port, asked, now, "Get Answer")
        until(port, asked, finished("Стих"))
        assert (sent[0]["model"], sent[0]["max_completion_tokens"], sent[0]["messages"][0]["content"]) == ("kimi-k3.2-flash", 2000, 'Пиши "стихи"')

        # A model that was saved before its Kimi model ended goes on with a current one.
        file = port.data / "models" / "storage.json"
        kept = file.read_bytes()
        assert b"kimi-k3.2-flash" in kept
        file.write_bytes(kept.replace(b"kimi-k3.2-flash", b"kimi-k2.6"))
        asked, now = port.open("ask", preferences=KIMI)
        choose(port, asked, now, next(value for value in choices(now) if value != "default"))
        port.search(asked, "Ещё стих")
        do(port, asked, now, "Get Answer")
        until(port, asked, finished("Ещё стих"))
        assert sent[-1]["model"] == "kimi-k3"

        view = submit(port, session, do(port, session, view, "Edit Model", "Поэт"), "Save Model", name="Прозаик")
        assert sorted(titles(view)) == ["Default Model", "Прозаик"]
        do(port, session, view, "Remove", "Прозаик")
        answer.update(YES)
        view = do(port, session, view, "Remove", "Прозаик")
        assert titles(view) == ["Default Model"] and len(calls(port, "confirm")) == 2 and KEY.encode() not in stored(port)


# ---- AI by Vercel

VERCEL = {"AI_GATEWAY_API_KEY": KEY, "AI_MODEL": "open/one, open/two"}
CATALOG = {"data": [{"id": "open/one", "name": "One", "type": "language", "context_window": 128000}, {"id": "zai/glm-5.4", "name": "GLM 5.4", "type": "language"},
                    {"id": "new/три", "name": "Bad", "type": "language"}, {"id": "new/three", "name": "Three 👋", "type": "language"}, {"id": "draw/x", "name": "X", "type": "image"}]}


def vercel(answer, sent, catalog=lambda: (200, CATALOG)):
    """The part of the AI Gateway that is used. `answer` gets the body of a question."""
    def routes(method, url, query, headers, body):
        assert headers["authorization"] == f"Bearer {KEY}" and not query
        if (method, url) == ("GET", "ai-gateway.vercel.sh/v1/models"):
            return catalog()
        assert (method, url) == ("POST", "ai-gateway.vercel.sh/v1/chat/completions")
        sent.append(body)
        return answer(body)
    return web(routes)


def test_vercel_models_are_loaded(data):
    state, sent = [(401, {})], []
    with vercel(lambda _: sse("Да"), sent, lambda: state[0]) as (origin, _), port_of("ai-by-vercel", data, origin) as port:
        port.open("refresh-models", error="Add your AI Gateway API key")
        port.open("refresh-models", preferences=VERCEL, error="Check your API key")
        state[0] = (502, "x")
        port.open("refresh-models", preferences=VERCEL, error="HTTP 502")
        state[0] = (200, {"data": CATALOG["data"][:1]})
        port.open("refresh-models", preferences={**VERCEL, "tokenPassOnly": True}, error="none of the Token Pass models")
        state[0] = (200, CATALOG)
        assert "Refreshed" in said(port.open("refresh-models", preferences=VERCEL)[1])

        # Any of them can be used; what was typed stays.
        session, view = port.open("ask-vercel-ai", preferences=VERCEL)
        form = do(port, session, view, "Start New Conversation")
        view = submit(port, session, form, "Choose Another Gateway Model", question="Вопрос")
        assert titles(view) == ["One", "GLM 5.4", "Three 👋"] and notes(row(view, "One")) == ["128K context"]
        assert empty(port.search(session, "zzz")) == "No Matching Models" and titles(port.search(session, "three")) == ["Three 👋"]
        form = do(port, session, port.search(session, ""), "Use This Model", "Three 👋")
        assert (fields(form)["question"]["defaultValue"], fields(form)["model"]["defaultValue"]) == ("Вопрос", "new/three")
        submit(port, session, form, "Ask Question")
        until(port, session, finished("Вопрос"))
        assert sent[-1]["model"] == "new/three"

        # Token Pass never goes on with paid providers.
        session, view = port.open("ask-vercel-ai", preferences={**VERCEL, "tokenPassOnly": True})
        form = do(port, session, view, "Start New Conversation", "New Conversation")
        assert fields(form)["model"]["defaultValue"] != "open/one"
        submit(port, session, form, "Ask Question", question="Да?", model="zai/glm-5.4")
        until(port, session, finished("Да?"))
        assert sent[-1]["providerOptions"] == {"gateway": {"only": ["token-pass"]}} and sent[-1]["model"] == "zai/glm-5.4"
        assert KEY.encode() not in stored(port)


def test_vercel_answers_and_recovers(data):
    answers, sent, answer = [], [], {"response": 0}
    with vercel(lambda _: answers.pop(0), sent) as (origin, _), port_of("ai-by-vercel", data, origin, copy=True, settings=True, confirm=lambda _: answer) as port:
        session, view = port.open("ask-vercel-ai")
        view = do(port, session, view, "Start New Conversation")
        assert buttons(view)[0] == "Open Settings" and "vercel.com" in markdown(view)
        do(port, session, view, "Open Settings")

        session, view = port.open("ask-vercel-ai", preferences=VERCEL)
        assert titles(view) == ["New Conversation"]
        view = port.search(session, "Что *это*?")
        form = do(port, session, view, "Start New Conversation with Search Text")
        assert fields(form)["question"]["defaultValue"] == "Что *это*?"
        submit(port, session, form, "Ask Question", error="Enter a question", question="  ")
        answers.append((402, {}))
        submit(port, session, form, "Ask Question", model="open/two")
        for reply, reason in [((401, {"error": {"message": KEY}}), "did not accept"), ((403, {"error": {"message": f"no access {KEY}"}}), "no access [hidden]"),
                              ((404, {}), '"open/two"'), ((429, {}), "a limit"), ((503, {}), "error 503"), (sse("пол", end=None), "dropped"), (sse("  "), "empty answer")]:
            view = until(port, session, finished("Что *это*?"))
            assert notes(row(view, "Что *это*?")) == ["Not answered"] and KEY not in dumps(view)
            answers.append(reply)
            do(port, session, view, "Try Again")
            view = until(port, session, lambda view: ready(view) and reason in aside(view, "Что *это*?"))
        assert "Not answered" in dumps(back(port, session, view)) and not (port.data / "conversations").exists()
        view = do(port, session, port.search(session, ""), "View Conversation")
        form = do(port, session, view, "Edit Question")
        answers.append(sse("Это **кот**", "\n![x](https://spy.example/a)"))
        submit(port, session, form, "Ask Question", question="Что это?")
        view = until(port, session, finished("Что это?"))
        assert "Это **кот**" in aside(view, "Что это?") and "![x](" not in dumps(view) and row(view, "Что это?")["subtitle"] == "Q&A 1"
        do(port, session, view, "Copy Q&A")
        assert copied(port).startswith("Q: Что это?\n\nA: Это **кот**")
        assert sent[-1] == {"model": "open/two", "stream": True, "messages": [{"role": "user", "content": "Что это?"}]}

        # The conversation goes on with its own model.
        form = do(port, session, view, "Continue This Conversation")
        assert fields(form)["model"]["defaultValue"] == "open/two" and "1 earlier message" in remarks(form)["Context"]
        answers.append(sse("Мурзик"))
        submit(port, session, form, "Ask Question", question="Как зовут?")
        view = until(port, session, finished("Как зовут?"))
        assert titles(view) == ["Как зовут?", "Что это?"] and [message["role"] for message in sent[-1]["messages"]] == ["user", "assistant", "user"]
        view = back(port, session, view)
        titled = titles(view)[1]
        assert notes(row(view, titled)) == ["2 messages", "open/two"]
        do(port, session, view, "Copy Conversation", titled)
        assert copied(port).startswith("user: Что это?\n\nassistant: Это") and copied(port).endswith("assistant: Мурзик")

        assert do(port, session, view, "Delete Conversation", titled)["mode"] == "unchanged"
        answer.update(YES)
        view = do(port, session, view, "Delete Conversation", titled)
        assert titles(view) == ["New Conversation"] and "deleted" in said(view) and KEY.encode() not in stored(port)


def test_vercel_loses_no_answer(data):
    gate, sent = Event(), []

    def slowly(_):
        gate.wait(30)
        return sse("Важный ответ")
    with vercel(slowly, sent) as (origin, _), port_of("ai-by-vercel", data, origin, confirm=YES) as port:
        def ask(question, continued=None):
            session, view = port.open("ask-vercel-ai", preferences=VERCEL)
            if continued:
                view = do(port, session, view, "View Conversation", continued)
            form = do(port, session, view, "Continue This Conversation" if continued else "Start New Conversation")
            view = submit(port, session, form, "Ask Question", question=question)
            assert "Generating" in dumps(view) and buttons(view, row(view, question))[0] == "Stop"
            return session
        # The file is damaged while the answer arrives. The answer is saved later, and asked for once.
        session = ask("Первый")
        damage(port, "conversations")
        gate.set()
        view = until(port, session, lambda view: view["root"]["type"] == "Detail")
        eventually(lambda: len(sent) == 1)
        do(port, session, view, "Put the File Aside and Start Over")
        view = until(port, session, finished("Первый"))
        assert "not saved" in aside(view, "Первый") and "Важный ответ" in aside(view, "Первый")
        view = do(port, session, view, "Try Again")
        assert ready(view) and "not saved" not in aside(view, "Первый") and len(sent) == 1

        # Two windows go on with it at the same time.
        gate.clear()
        windows = [(ask(question, "Первый"), question) for question in ["Второй", "Третий"]]
        eventually(lambda: len(sent) == 3)
        gate.set()
        for session, question in windows:
            until(port, session, finished(question))
        assert sorted(titles(until(port, session, ready))) == ["Второй", "Первый", "Третий"]
        listed, view = port.open("ask-vercel-ai", preferences=VERCEL)
        view = do(port, listed, view, "Delete All Conversations")
        assert titles(view) == ["New Conversation"]
    with slow_answer("Начало") as origin, port_of("ai-by-vercel", data, origin) as port:
        session = ask("Стоп?")
        until(port, session, lambda view: "Начало" in aside(view, "Стоп?"))
        port.dispose(session)
        session, view = port.open("ask-vercel-ai", preferences=VERCEL)
        view = do(port, session, view, "View Conversation", "Стоп?")
        assert "Начало" in aside(view, "Стоп?") and "*Stopped*" in aside(view, "Стоп?")


def test_vercel_compares_models(data):
    sent = []

    def answer(body):
        return (429, {}) if body["model"] == "open/two" else sse("Ответ ", body["model"])
    with vercel(answer, sent) as (origin, _), port_of("ai-by-vercel", data, origin, copy=True) as port:
        session, form = port.open("ask-compare-models", preferences=VERCEL)
        submit(port, session, form, "Compare", error="Enter a question", models=["open/one"])
        submit(port, session, form, "Compare", error="Select at least one", question="Кто ты?")
        view = submit(port, session, form, "Add Another Gateway Model", question="Кто ты?", models=["open/one", "open/two"])
        form = do(port, session, view, "Use This Model", "Three 👋")
        assert fields(form)["models"]["defaultValue"] == ["open/one", "open/two", "new/three"]
        submit(port, session, form, "Compare")
        view = until(port, session, ready)
        assert [(p["title"], p["subtitle"]) for p in items(view)] == [("open/one", "Completed"), ("open/two", "Error"), ("new/three", "Completed")]
        assert "a limit" in aside(view, "open/two") and "Ответ new/three" in aside(view, "new/three")
        assert sorted(body["model"] for body in sent) == ["new/three", "open/one", "open/two"]
        do(port, session, view, "Copy Response", "open/one")
        assert copied(port) == "Ответ open/one"
        do(port, session, view, "Copy All Responses", "open/two")
        assert copied(port) == "open/one:\nОтвет open/one\n\nopen/two:\n(no answer)\n\nnew/three:\nОтвет new/three\n"
        assert titles(port.search(session, "two")) == ["open/two"] and empty(port.search(session, "zzz")) == "No Matching Models"
        form = do(port, session, port.search(session, ""), "New Comparison", "open/one")
        assert fields(form)["question"]["defaultValue"] == "" and len(fields(form)["models"]["defaultValue"]) == 3
        assert len(fields(port.open("ask-compare-models", preferences=VERCEL)[1])["models"]["defaultValue"]) == 3, "the models are remembered"


# ---- URL Editor Pro

ADDRESS = "https://u:p@example.com:8443/a%2Fb/%D0%B9?t=a+b&t=%D0%B9&e=&f&&x=1#Раздел"


def test_url_editor_changes_only_what_was_edited(data):
    downloads = Path(data) / "загрузки"
    downloads.mkdir()
    env = {"TEZBAR_PORT_FIXTURE_DOWNLOADS": str(downloads)}
    with port_of("url-editor-pro", data, env=env, read={"text": f" {ADDRESS}\n"}, copy=True, open=True) as port:
        session, view = port.open("url-editor-pro")
        assert "Found in the Clipboard" in markdown_of_first(view)
        form = do(port, session, view, "Paste and Parse")
        shown = fields(form)
        assert [shown[key]["defaultValue"] for key in ["protocol", "host", "port", "q0", "q1", "q2", "q3", "q5"]] == ["https", "example.com", "8443", "a b", "й", "", "", "1"]
        assert remarks(form)["Full URL"] == ADDRESS
        submit(port, session, form, "Copy to Clipboard")
        assert copied(port) == ADDRESS, "nothing was edited"
        view = type_in(port, session, shown["q1"], "новый & 👋")
        edited = ADDRESS.replace("t=%D0%B9", "t=%D0%BD%D0%BE%D0%B2%D1%8B%D0%B9%20%26%20%F0%9F%91%8B")
        assert remarks(view)["Full URL"] == edited
        submit(port, session, form, "Copy to Clipboard", q1="новый & 👋")
        assert copied(port) == edited

        # A new parameter, and one that is there already.
        form = do(port, session, form, "Add Query Parameter")
        submit(port, session, form, "Add This Parameter", error="Enter a name")
        form = submit(port, session, form, "Add This Parameter", newName="ключ", newValue="1 2")
        assert remarks(form)["Full URL"] == edited.replace("#", "&%D0%BA%D0%BB%D1%8E%D1%87=1%202#")
        form = do(port, session, form, "Add Query Parameter")
        form = submit(port, session, form, "Add This Parameter", newName="x", newValue="9")
        final = edited.replace("x=1#", "x=9&%D0%BA%D0%BB%D1%8E%D1%87=1%202#")
        assert remarks(form)["Full URL"] == final

        view = submit(port, session, form, "Show QR Code")
        assert "data:image/png;base64," in dumps(view) and final in markdown(view)
        for number in range(2):
            assert "Saved to Downloads" in said(do(port, session, view, "Save QR Code to Downloads"))
        files = sorted(path.name for path in downloads.iterdir())
        assert len(files) == 2 and all(name.startswith("qr_https_example.com_20") for name in files)
        assert all(path.read_bytes().startswith(b"\x89PNG") for path in downloads.iterdir()) and Path(calls(port, "open")[-1]["target"]).parent == downloads
        assert "Saved to history" in said(submit(port, session, back(port, session, view), "Save to History", alias="Мой адрес"))

        # Other kinds of addresses, and what is none.
        for address in ["mailto:ann@example.com?subject=Hello%20World", "myapp:open?x=1&x=", "http://[2001:db8::1]:8080/", "https://пример.рф/путь?имя=Иван"]:
            session, view = port.open("url-editor-pro")
            form = do(port, session, port.search(session, address), "Parse and Edit")
            submit(port, session, form, "Copy to Clipboard")
            assert copied(port) == address
        assert "Parse and Edit" not in dumps(port.search(session, "не адрес"))


def markdown_of_first(view):
    return aside(view, titles(view)[0])


def test_url_editor_keeps_a_history(data):
    answer = {"response": 0}
    with port_of("url-editor-pro", data, read={"text": "no address"}, copy=True, confirm=lambda _: answer) as port:
        for address, alias in [("https://a.b/1", ""), ("https://a.b/2", "Второй 👋"), ("https://a.b/1", "")]:
            session, view = port.open("url-editor-pro")
            form = do(port, session, port.search(session, address), "Parse and Edit")
            submit(port, session, form, "Save to History", alias=alias)
        session, view = port.open("url-editor-pro")
        assert titles(view) == ["Type or Copy a URL", "https://a.b/1", "[Второй 👋]"]
        do(port, session, view, "Copy URL", "[Второй 👋]")
        assert copied(port) == "https://a.b/2" and "data:image/png" in dumps(view)
        assert titles(port.search(session, "ВТОРОЙ"))[1:] == ["[Второй 👋]"]
        view = port.search(session, "")
        form = do(port, session, view, "Edit This URL", "[Второй 👋]")
        assert fields(form)["alias"]["defaultValue"] == "Второй 👋"
        view = do(port, session, back(port, session, form), "Delete from History", "https://a.b/1")
        assert len(titles(view)) == 2
        assert do(port, session, view, "Clear History")["mode"] == "unchanged"
        answer.update(YES)
        assert len(titles(do(port, session, view, "Clear History"))) == 1
        file = damage(port, "history")
        session, view = port.open("url-editor-pro")
        assert "damaged" in markdown(view) and file.read_text() == '{"items": 5'


def test_url_editor_makes_variants(data):
    answer = {"response": 0}
    with port_of("url-editor-pro", data, read={"text": "https://a.b/x/й?q=1"}, copy=True, confirm=lambda _: answer) as port:
        session, view = port.open("url-editor-pro")
        view = do(port, session, view, "Generate Variants")
        assert titles(view) == ["https://a.b", "https://a.b/x", "https://a.b/x/й"]
        do(port, session, view, "Copy URL", "https://a.b/x")
        do(port, session, view, "Copy Original URL", "https://a.b/x")
        assert [call["text"] for call in calls(port, "copy")] == ["https://a.b/x", "https://a.b/x/й?q=1"]
        assert titles(port.search(session, "shorten")) == ["https://a.b"] and empty(port.search(session, "zzz")) == "No Variants Found"

        session, view = port.open("url-editor-pro")
        view = do(port, session, view, "Manage Templates")
        names = titles(view)
        assert names == ["Shorten URL", "Remove Query Parameters", "Path Hierarchy"]
        form = do(port, session, view, "Create New Template Group")
        for reason, change in [("needs a name", {"template0": "x"}), ("Template 1 cannot be empty", {"name": "Свой"}), ("unmatched braces", {"name": "Свой", "template0": "{{host}"}),
                               ("already exists", {"name": "Shorten URL", "template0": "x"})]:
            submit(port, session, form, "Create Template Group", error=reason, **change)
        form = submit(port, session, form, "Add Template", name="Свой", template0="{{host}}{{path:1}}")
        assert fields(form)["name"]["defaultValue"] == "Свой"
        form = submit(port, session, submit(port, session, form, "Add Template", template1="x"), "Remove Template 2")
        view = submit(port, session, form, "Create Template Group", template1="mirror://{{host}}{{query}}")
        assert titles(view) == [*names, "Свой"] and "created" in said(view)
        for name in names:
            view = do(port, session, view, "Disable", name)
        view = do(port, session, back(port, session, view), "Generate Variants")
        assert titles(view) == ["a.b/x", "mirror://a.b?q=1"]
        view = do(port, session, back(port, session, view), "Manage Templates")
        view = do(port, session, view, "Disable", "Свой")
        assert empty(do(port, session, back(port, session, view), "Generate Variants")) == "No Variants Generated"

        session, view = port.open("url-editor-pro")
        view = do(port, session, view, "Manage Templates")
        view = do(port, session, view, "Duplicate", "Свой")
        assert titles(view)[-1] == "Свой (Copy)"
        view = submit(port, session, do(port, session, view, "Edit Template Group", "Свой (Copy)"), "Save Changes", name="Другой")
        assert "Другой" in titles(do(port, session, view, "Delete Template Group", "Другой")) and len(calls(port, "confirm")) == 1
        answer.update(YES)
        for name in titles(view):
            view = do(port, session, view, "Delete Template Group", name)
        assert empty(view) == "No Template Groups Found"
        _, view = port.open("url-editor-pro")
        assert port.data.joinpath("templates", "storage.json").exists() and "Manage Templates" in dumps(view)


# ---- Smallpdf

def test_smallpdf_opens_its_tools(data):
    with port_of("smallpdf", data, open=True, copy=True) as port:
        session, view = port.open("smallpdf-tools")
        assert len(titles(view)) == 35 and [p["title"] for p in items(view, "List.Section")][:3] == ["Compress", "Convert", "AI PDF"]
        do(port, session, view, "Open Compress PDF", "Compress PDF")
        do(port, session, view, "Open Request Signatures (Sign.com)")
        do(port, session, view, "Copy Link", "PDF OCR")
        assert [call["target"] for call in calls(port, "open")] == ["https://smallpdf.com/compress-pdf", "https://sign.com/smallpdf"]
        assert copied(port) == "https://smallpdf.com/pdf-ocr"
        assert titles(port.search(session, "word PDF")) == ["PDF to Word", "Word to PDF", "Unlock PDF", "Protect PDF"]
        assert empty(port.search(session, "👋")) == "No Matching Tools"
    with port_of("smallpdf", data, open=False) as port:
        session, view = port.open("smallpdf-tools")
        do(port, session, view, "Open Compress PDF", error="could not open the URL")


# ---- Moodist

SOUND = b"ID3\x04" + b"x" * 60


def flat(entries):
    for entry in entries:
        yield entry
        yield from flat(entry.get("items") or [])


def moodist(data, origin=None, **other):
    """The port with the rules of the app for menus. `port.menu` is the menu as it is shown."""
    shown = {}

    def show(spec):
        every = list(flat(spec["items"]))
        ids = [entry["id"] for entry in every]
        assert spec["resourceId"] == "moodist" and spec["icon"] == "resources/icon.png" and (LANE / "moodist" / spec["icon"]).is_file()
        assert len(ids) == len(set(ids)) <= 128 and all(re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_.:-]*", key) for key in ids), ids
        assert {entry["commandName"] for entry in every if "commandName" in entry} <= {"mix-sounds", "manage-presets", "set-timer"}
        shown["now"] = spec
        return True

    def hide(_):
        shown.clear()
        return True
    effects = {"tray": show, "untray": hide, "retain": lambda p: {"retained": True, "key": p["key"]}, "release": lambda p: {"retained": False, "key": p["key"]}}
    port = port_of("moodist", data, origin, **{**effects, **other})
    port.menu = shown
    return port


def sounds(answer=lambda url: (200, SOUND)):
    def routes(method, url, query, headers, body):
        assert method == "GET" and url.startswith("moodist.mvze.net/sounds/") and not query
        return answer(url.rsplit("/", 1)[1])
    return web(routes)


def heard(port):
    """What sounds, with its loudness."""
    file = port.data / "fixture-audio.json"
    return json.loads(file.read_text()) if file.exists() else {}


def entries(port):
    return {entry["id"]: entry["title"] for entry in flat(port.menu["now"]["items"])}


def click(port, entry):
    assert entry in entries(port), entries(port)
    assert port.request("background.event", resourceId="moodist", actionId=entry) is True


def playing(title):
    return lambda view: "🔊" in notes(row(view, title))


def seed(data, sounds_, presets=(), **mix):
    """A mix and presets of an earlier time, with their downloaded sounds."""
    root = Path(data) / "data"
    for name in ["river", "waves", "wind"]:
        (root / "sounds" / "nature").mkdir(parents=True, exist_ok=True)
        (root / "sounds" / "nature" / f"{name}.mp3").write_bytes(SOUND)
    for store, value in [("mix", {"master": 100, "sounds": [{"id": id, "volume": volume} for id, volume in sounds_], **mix}), ("presets", {"items": list(presets)})]:
        (root / store).mkdir(exist_ok=True)
        (root / store / "storage.json").write_text(dumps(value), encoding="utf-8")


def test_moodist_plays_until_it_is_stopped(data):
    with sounds() as (origin, seen), moodist(data, origin, open=True) as port:
        session, view = port.open("mix-sounds")
        assert len(titles(view)) == 89 and not port.menu and not port.calls and notes(row(view, "River")) == ["↓"]
        do(port, session, view, "Play", "River")
        view = until(port, session, playing("River"))
        assert notes(row(view, "River")) == ["🔊", "50%"] and view["title"] == "Moodist — 1 playing" and heard(port) == {"river": 50}
        assert seen[0][2] == "/sounds/nature/river.mp3" and calls(port, "retain") == [{"key": "moodist", "durable": False, "data": {}}]
        assert port.menu["now"]["title"] == "1" and entries(port)["sound:river"] == "River · 50%"
        do(port, session, view, "Play", "White Noise")
        view = until(port, session, playing("White Noise"))
        assert seen[1][2] == "/sounds/noise/white-noise.wav" and heard(port) == {"river": 50, "white-noise": 50}

        view = do(port, session, view, "Increase Volume", "River")
        view = do(port, session, view, "Decrease Volume", "White Noise")
        assert heard(port) == {"river": 55, "white-noise": 45}
        view = do(port, session, do(port, session, view, "Set Volume", "River"), "Set Volume", "25%")
        view = do(port, session, do(port, session, view, "Master Volume", "River"), "Set Volume", "50%")
        assert heard(port) == {"river": 13, "white-noise": 23} and view["title"].endswith("Master 50%")

        # A closed window ends nothing.
        port.dispose(session)
        assert heard(port) == {"river": 13, "white-noise": 23} and port.menu
        session, view = port.open("mix-sounds")
        view = do(port, session, view, "Pause Mix", "River")
        assert heard(port) == {} and port.menu["now"]["title"] == "" and "Paused" in port.menu["now"]["tooltip"]
        assert titles(choose(port, session, view, "in-mix")) == ["River", "White Noise"]
        view = do(port, session, view, "Resume", "River")
        assert heard(port) == {"river": 13}
        view = do(port, session, view, "Resume Mix" if "Resume Mix" in dumps(view) else "Resume", "White Noise")
        assert heard(port) == {"river": 13, "white-noise": 23}
        view = do(port, session, view, "Stop", "River")
        assert heard(port) == {"white-noise": 23} and titles(view) == ["White Noise"]
        view = choose(port, session, view, "noise")
        assert titles(view) == ["White Noise", "Pink Noise", "Brown Noise"]
        view = do(port, session, view, "Toggle Layout", "White Noise")
        assert titles(view, "Grid.Item") == ["White Noise", "Pink Noise", "Brown Noise"] and row(view, "White Noise", "Grid.Item")["subtitle"] == "🔊 45%"
        assert empty(port.search(session, "zzz"), "Grid") == "No Matching Sounds"
        view = do(port, session, port.search(session, ""), "Toggle Layout")
        do(port, session, view, "Open Moodist Website", "White Noise")
        view = do(port, session, view, "Stop All", "White Noise")
        assert heard(port) == {} and not port.menu and calls(port, "release") == [{"key": "moodist"}] and view["title"] == "Moodist"
        assert empty(choose(port, session, view, "in-mix")) == "Nothing in the Mix"


def test_moodist_downloads_can_fail_and_be_cancelled(data):
    gate, answers = Event(), []

    def answer(name):
        if name == "waves.mp3":
            gate.wait(30)
        return answers.pop(0) if answers and name == "wind.mp3" else (200, SOUND)
    with sounds(answer) as (origin, seen), moodist(data, origin) as port:
        session, view = port.open("mix-sounds", preferences={"defaultVolume": "75"})
        view = do(port, session, view, "Play", "Waves")
        assert notes(row(view, "Waves")) == ["Downloading…"] and not ready(view)
        eventually(lambda: seen)
        view = do(port, session, view, "Cancel Download", "Waves")
        assert notes(row(view, "Waves")) == ["↓"] and ready(view)
        gate.set()
        view = until(port, session, lambda view: notes(row(view, "Waves")) == [])
        assert heard(port) == {} and not port.menu
        view = do(port, session, view, "Play Only This", "Waves")
        assert heard(port) == {"waves": 75}, "the finished download is used"

        for reply, reason in [((500, ""), "HTTP 500"), ((200, "<!doctype html>"), "sent something else"), ((200, b"ID3 BROKEN"), "could not be played")]:
            answers.append(reply)
            do(port, session, view, "Play", "Wind")
            view = until(port, session, lambda view: ready(view) and reason in dumps(view))
            assert reason in row(view, "That Did Not Work")["subtitle"]
            assert heard(port) == {"waves": 75} and reason in entries(port)["note"]
        (port.data / "sounds" / "nature" / "wind.mp3").unlink()
        view = do(port, session, view, "Remove from Mix", "Wind")
        do(port, session, view, "Play", "Wind")
        view = until(port, session, playing("Wind"))
        assert "That Did Not Work" not in titles(view) and heard(port) == {"waves": 75, "wind": 75}


def test_moodist_plays_nothing_without_its_menu(data):
    for refusal in [{"tray": False}, {"tray": RuntimeError("no menu")}, {"retain": {"retained": False}}]:
        seed(data, [("river", 40)])
        with moodist(data, **refusal) as port:
            port.open("toggle-playback", error="nothing is played" if not isinstance(refusal.get("tray"), Exception) else "no menu")
            assert heard(port) == {} and not port.menu


def test_moodist_commands_without_a_window(data):
    with moodist(data) as port:
        assert "Nothing in the mix" in said(port.open("toggle-playback")[1]) and "Nothing was playing" in said(port.open("stop-all")[1])
        port.open("load-preset", arguments={"preset": "x"}, error="no saved presets")
        port.open("load-preset", arguments={"preset": " "}, error="Enter the name")
        assert not port.calls
    presets = [{"id": "p1", "name": "Дождь ночью", "sounds": [{"id": "river", "volume": 30}, {"id": "waves", "volume": 60}], "master": 50, "created": 1},
               {"id": "p2", "name": "Дождь 👋", "sounds": [{"id": "wind", "volume": 80}], "master": 100, "created": 2}]
    seed(data, [("river", 40)], presets)
    with moodist(data) as port:
        # A mix of the last time waits, paused.
        assert "Playing 1 sound" in said(port.open("toggle-playback", preferences={"showMenuBarCount": False})[1])
        assert heard(port) == {"river": 40} and port.menu["now"]["title"] == ""
        assert "Paused 1 sound" in said(port.open("toggle-playback")[1]) and heard(port) == {}
        port.open("load-preset", arguments={"preset": "дождь"}, error="No single preset")
        assert "Дождь ночью" in said(port.open("load-preset", arguments={"preset": "НОЧЬЮ"})[1])
        assert heard(port) == {"river": 15, "waves": 30} and entries(port)["preset:p1"].startswith("✓ Дождь ночью")
        assert "Stopped 2 sounds" in said(port.open("stop-all")[1]) and heard(port) == {} and not port.menu


def test_moodist_menu_controls_the_mix(data):
    preset = {"id": "p1", "name": "Ночь", "sounds": [{"id": "wind", "volume": 80}], "master": 100, "created": 1}
    seed(data, [("river", 40), ("waves", 60)], [preset])
    with moodist(data) as port:
        assert "Moodist is in the" in said(port.open("menu-bar")[1])
        assert calls(port, "retain") == [{"key": "moodist", "durable": True, "data": {}}] and heard(port) == {}
        click(port, "resume")
        assert heard(port) == {"river": 40, "waves": 60} and "pause" in entries(port)
        click(port, "volume:river:100")
        click(port, "master:50")
        assert heard(port) == {"river": 50, "waves": 30} and entries(port)["master:50"] == "✓ 50%"
        click(port, "remove:waves")
        click(port, "pause")
        assert heard(port) == {} and "sound:waves" not in entries(port)
        click(port, "preset:p1")
        assert heard(port) == {"wind": 80} and entries(port)["preset:p1"].startswith("✓ ")
        # An entry of an older menu, and one that nobody offered, are no reason to end.
        for unknown in ["volume:river:33", "preset:gone", "x"]:
            assert port.request("background.event", resourceId="moodist", actionId=unknown) is True
        click(port, "stop-all")
        assert heard(port) == {} and port.menu, "this menu stays"
        click(port, "preset:p1")
    # Tezbar starts again: the menu is back, and nothing plays by itself.
    with moodist(data) as port:
        assert port.request("background.activate", key="moodist", data={}) is True
        assert heard(port) == {} and entries(port)["sound:wind"] == "Wind · 80%" and "resume" in entries(port)
        click(port, "remove-menu")
        assert not port.menu and calls(port, "release") == [{"key": "moodist"}]
        assert json.loads((port.data / "mix" / "storage.json").read_text(encoding="utf-8"))["menu"] is False


def test_moodist_presets_are_managed(data):
    answer = {"response": 0}
    seed(data, [("river", 40)])
    with moodist(data, confirm=lambda _: answer) as port:
        session, view = port.open("manage-presets")
        form = do(port, session, view, "Save Current Mix", "Save Current Mix as Preset")
        submit(port, session, form, "Save Preset", error="Enter a name")
        view = submit(port, session, form, "Save Preset", name="Тихая река 👋")
        assert "Saved" in said(view) and notes(row(view, "Тихая река 👋")) == ["Paused", "1 sound", "Master 100%"]
        form = do(port, session, view, "Save Current Mix", "Save Current Mix as Preset")
        submit(port, session, form, "Save Preset", error="already exists", name="ТИХАЯ РЕКА 👋")
        view = submit(port, session, form, "Save Preset", name="Second")
        view = do(port, session, view, "Load Preset", "Second")
        assert heard(port) == {"river": 40} and notes(row(view, "Second"))[0] == "Playing"
        mixer, now = port.open("mix-sounds")
        do(port, mixer, now, "Increase Volume", "River")
        view = until(port, session, lambda view: notes(row(view, "Second"))[0] == "Modified")
        assert do(port, session, view, "Overwrite with Current Mix", "Second")["mode"] == "unchanged"
        assert do(port, session, view, "Delete Preset", "Second")["mode"] == "unchanged"
        view = do(port, session, view, "Reload Preset", "Second")
        assert heard(port) == {"river": 40}
        do(port, mixer, now, "Increase Volume", "River")
        answer.update(YES)
        view = do(port, session, view, "Overwrite with Current Mix", "Second")
        assert "Updated" in said(view) and notes(row(view, "Second"))[0] == "Playing"
        view = submit(port, session, do(port, session, view, "Rename", "Second"), "Rename Preset", name="Вторая")
        view = do(port, session, view, "Pin", "Вторая")
        assert titles(view)[1:] == ["Вторая", "Тихая река 👋"] and any("📌" in title or "✓" in title for title in entries(port).values())
        assert titles(port.search(session, "тихая")) == ["Тихая река 👋"] and empty(port.search(session, "zzz")) == "No Matching Presets"
        view = do(port, session, port.search(session, ""), "Delete Preset", "Вторая")
        assert "Deleted" in said(view) and titles(view)[1:] == ["Тихая река 👋"] and heard(port) == {"river": 45}
        file = damage(port, "presets")
        assert "damaged" in markdown(port.open("manage-presets")[1]) and file.read_text() == '{"items": 5'


def test_moodist_sleep_timer(data):
    seed(data, [("river", 40)])
    with moodist(data) as port:
        port.open("toggle-playback")
        session, view = port.open("set-timer")
        assert "Current Timer" not in remarks(view)
        view = type_in(port, session, fields(view)["duration"], "custom")
        for wrong in ["", "0", "1.5", "2000", "час"]:
            submit(port, session, view, "Start Timer", error="Enter whole minutes", custom=wrong)
        view = submit(port, session, view, "Start Timer", custom="90")
        assert "set for 1h 30m" in said(view) and remarks(view)["Current Timer"] == "1h 30m left" and entries(port)["timer"] == "Sleep Timer · 1h 30m left"
        view = do(port, session, view, "Cancel Timer")
        assert "Current Timer" not in remarks(view) and entries(port)["set-timer"] == "Set Sleep Timer…" and heard(port) == {"river": 40}
    # The timer ends without any window.
    seed(data, [("river", 40)], timer=int(time.time() * 1000) + 9000)
    with moodist(data) as port:
        port.open("toggle-playback")
        assert heard(port) == {"river": 40} and entries(port)["timer"] == "Sleep Timer · 1m left"
        session, _ = port.open("mix-sounds")
        port.dispose(session)
        end = time.monotonic() + 30
        while heard(port) or "resume" not in entries(port):
            assert time.monotonic() < end, "the timer did not end"
            # The host answers calls from the background while it waits for a reply.
            port.request("background.event", resourceId="moodist", actionId="nothing")
            time.sleep(0.2)
        assert "timer" not in entries(port) and "resume" in entries(port)


# ---- Monorepo Manager

def write(root, path, value):
    file = root / path
    file.parent.mkdir(parents=True, exist_ok=True)
    file.write_text(value if isinstance(value, str) else dumps(value), encoding="utf-8")


def monorepo(data):
    root = Path(data) / "проекты 👋"
    write(root, "Shop/package.json", {"name": "shop", "private": True, "workspaces": ["packages/*", "../*"]})
    write(root, "Shop/packages/ui/package.json", {"name": "@shop/ui", "version": "1.2.0", "description": "Кнопки", "meta": {"team": "дизайн"}})
    write(root, "Shop/packages/ui/README.md", "# UI\n![x](https://spy.example/a.png)")
    write(root, "Shop/packages/api/package.json", {"name": "@shop/api"})
    write(root, "Shop/teams.json", {"Дизайн": {"slack": "#ui team", "project": "https://jira.example/UI", "directlyResponsibleIndividual": "Lead", "contributors": ["One", "Two"]}})
    write(root, "Shop/.git/config", '[remote "origin"]\n\turl = https://user:SECRET@git.example/shop/app.git\n')
    write(root, "notes; rm/list.txt", "x")
    return root


def test_monorepo_shows_projects_and_packages(data):
    root = monorepo(data)
    apps = [{"name": "Visual Studio Code", "path": "/Apps/Code"}, {"name": "Editor 👋", "path": "/Apps/Editor"}]
    settings = {"rootSourceFolder": str(root), "mainFieldName": "meta", "slackRedirectLink": "https://x.slack.example/app?channel={query}"}
    with port_of("monorepo-manager", data, open=True, using=True, reveal=True, copy=True, settings=True, apps=apps) as port:
        session, view = port.open("manageMonorepo")
        assert "Choose the Folder" in markdown(view)
        do(port, session, view, "Open Settings")
        assert "Not Found" in markdown(port.open("manageMonorepo", preferences={"rootSourceFolder": str(root / "none")})[1])

        session, view = port.open("manageMonorepo", preferences=settings)
        assert titles(view) == ["Shop", "notes; rm"] and "SECRET" not in dumps(view)
        shop, plain = str(root / "Shop"), str(root / "notes; rm")
        assert "Show List of Packages" not in buttons(view, row(view, "notes; rm"))
        do(port, session, view, "Open Remote URL", "Shop")
        assert calls(port, "open")[-1]["target"] == "https://git.example/shop/app"
        do(port, session, view, "Open in Visual Studio Code", "notes; rm")
        assert calls(port, "using")[-1] == {"path": plain, "appPath": "/Apps/Code"}
        do(port, session, view, "Open in Sublime Text", "Shop", error="was not found")
        do(port, session, view, "Show in Finder" if MAC else "Show in Explorer", "Shop")
        do(port, session, view, "Copy Path", "Shop")
        assert calls(port, "reveal")[-1] == {"path": shop} and copied(port) == shop
        port.request("session.call", sessionId=session, operation="extension:invoke-action",
                     payload={"actionId": action(view, "Open in Terminal", row(view, "notes; rm")), "formValues": {}})
        if MAC:
            assert calls(port, "using")[-1]["path"] == plain and calls(port, "using")[-1]["appPath"].endswith("Terminal.app")
        else:
            assert json.loads((port.data / "fixture-terminal.json").read_text(encoding="utf-8"))["folder"] == plain
        listed = do(port, session, view, "Open With…", "Shop")
        assert titles(listed) == ["Editor 👋", "Visual Studio Code"] and empty(port.search(session, "zzz")) == "No Applications Found"
        do(port, session, port.search(session, ""), "Open", "Editor 👋")
        assert calls(port, "using")[-1] == {"path": shop, "appPath": "/Apps/Editor"}

        view = do(port, session, back(port, session, listed), "Show List of Packages", "Shop")
        assert titles(view) == ["@shop/api", "@shop/ui", "shop"] and notes(row(view, "@shop/ui")) == ["👥 дизайн"]
        do(port, session, view, "Open Slack Channel", "@shop/ui")
        do(port, session, view, "Open Jira Project Link", "@shop/ui")
        assert [call["target"] for call in calls(port, "open")][-2:] == ["https://x.slack.example/app?channel=ui%20team", "https://jira.example/UI"]
        assert "Open Slack Channel" not in buttons(view, row(view, "@shop/api"))
        assert titles(port.search(session, "кнопки")) == ["@shop/ui"] and empty(port.search(session, "zzz")) == "No Packages Found"
        view = do(port, session, port.search(session, ""), "See Package Details", "@shop/ui")
        text = markdown(view)
        assert all(part in text for part in ["1.2.0", "[#ui team](https://x.slack.example/", "Lead", "- Two", "# UI"]) and "![x](" not in dumps(view)


def test_monorepo_remembers_and_throws_away(data):
    root, answer = monorepo(data), {"response": 0}
    settings = {"rootSourceFolder": str(root)}
    with port_of("monorepo-manager", data, confirm=lambda _: answer) as port:
        session, view = port.open("manageMonorepo", preferences=settings)
        write(root, "New/package.json", {"name": "new"})
        assert titles(port.open("manageMonorepo", preferences=settings)[1]) == ["Shop", "notes; rm"], "the list is remembered"
        view = do(port, session, view, "Clear Cache", "Shop")
        assert titles(view) == ["New", "Shop", "notes; rm"] and titles(port.search(session, "NEW")) == ["New"]
        view = port.search(session, "")
        assert do(port, session, view, "Move to Trash", "New")["mode"] == "unchanged" and (root / "New").is_dir()
        answer.update(YES)
        view = do(port, session, view, "Move to Trash", "New")
        assert titles(view) == ["Shop", "notes; rm"] and not (root / "New").exists() and (port.data / "fixture-trash" / "New").is_dir()
        do(port, session, port.search(session, ""), "Move to Trash", "Shop")
        (root / "notes; rm" / "list.txt").unlink()
        (root / "notes; rm").rmdir()
        do(port, session, view, "Move to Trash", "notes; rm", error="no longer there")
        assert empty(do(port, session, view, "Clear Cache", "Shop")) == "No Projects Found" and root.is_dir()


# ---- Time Addition Calculator

def lines(view):
    return items(view, "Form.TextField")


def test_time_calculator_adds_up(data):
    with port_of("time-calculator", data, copy=True) as port:
        session, view = port.open("calculate-time")
        assert len(lines(view)) == 10 and remarks(view)["Total Time"] == "0:00 (0.000 hours)"
        view = type_in(port, session, lines(view)[0], "0830")
        assert (lines(view)[0]["value"], lines(view)[0]["replacementBase"]) == ("08:30", "0830")
        for at, text, total, wrong in [(1, "8.25", "16:45 (16.750 hours)", None), (2, "1:60", "16:45 (16.750 hours)", "Minutes must be between 0-59"),
                                       (2, "1:59", "18:44 (18.733 hours)", None), (3, "-2", "18:44 (18.733 hours)", "Time cannot be negative"),
                                       (3, "привет 👋", "18:44 (18.733 hours)", "Invalid decimal format"), (3, "9" * 300, "18:44 (18.733 hours)", "This time is too long"),
                                       (3, "", "18:44 (18.733 hours)", None), (4, "100:16", "119:00 (119.000 hours)", None)]:
            view = type_in(port, session, lines(view)[at], text)
            assert remarks(view)["Total Time"] == total and lines(view)[at].get("error") == wrong, (text, remarks(view))
        view = type_in(port, session, lines(view)[9], "0100")
        assert len(lines(view)) == 11, "a new line after the last one"
        assert "Added 5" in said(do(port, session, view, "Add More Lines"))
        # The form sends what was typed last.
        reply = port.act(session, action(view, "Copy Total"), **{lines(view)[4]["id"]: "0:16"})
        assert copied(port) == "Total: 20:00 (20.000 hours)" and "Copied" in said(reply)
        view = do(port, session, view, "Clear All")
        assert len(lines(view)) == 10 and remarks(view)["Total Time"].startswith("0:00") and all(line["defaultValue"] == "" for line in lines(view))


# ---- Kinopio Inbox

def test_kinopio_sends_a_card_once(data):
    answers, text = [], "  Привет 👋\n- [ ] дело "

    def routes(method, url, query, headers, body):
        assert (method, url, query, headers["authorization"]) == ("POST", "api.kinopio.club/card/to-inbox", "", KEY)
        assert body == {"name": text, "status": 200}
        return answers.pop(0)
    with web(routes) as (origin, seen), port_of("kinopio-inbox", data, origin, open=True, settings=True) as port:
        session, view = port.open("add-card")
        assert "User, Settings, API Key" in markdown(view)
        do(port, session, view, "Open Settings")
        session, form = port.open("add-card", preferences={"apiKey": KEY})
        submit(port, session, form, "Save Card", error="Type something", name=" \n ")
        submit(port, session, form, "Save Card", error="longer than 4000", name="я" * 4001)
        assert not seen
        for reply, reason in [((401, {"status": 401}), "did not accept"), ((200, {"status": 404}), "no inbox"), ((429, {}), "Wait half a minute"), ((500, "x"), "error 500"),
                              ((302, "", {"Location": f"{origin}/spy.example/"}), "error 302")]:
            answers.append(reply)
            submit(port, session, form, "Save Card", error=reason, name=text)
        answers.append((200, {"id": "c1", "name": text}))
        view = submit(port, session, form, "Save Card", name=text)
        assert "Saved card" in said(view) and len(seen) == 6 and fields(view)["name"]["defaultValue"] == ""
        assert "usual 300" in dumps(type_in(port, session, fields(view)["name"], "я" * 301))
        do(port, session, view, "Open Inbox")
        port.dispose(session)

        # What was not sent is there again.
        session, form = port.open("add-card", preferences={"apiKey": KEY})
        assert fields(form)["name"]["defaultValue"] == "я" * 301
        type_in(port, session, fields(form)["name"], "")
        port.dispose(session)
        assert fields(port.open("add-card", preferences={"apiKey": KEY})[1])["name"]["defaultValue"] == ""
        assert port.open("open-inbox")[1]["mode"] == "no-view"
        assert [call["target"] for call in calls(port, "open")] == ["https://kinopio.club/inbox"] * 2 and KEY.encode() not in stored(port)
    with port_of("kinopio-inbox", data) as port:
        session, form = port.open("add-card", preferences={"apiKey": KEY})
        submit(port, session, form, "Save Card", error="may have been saved", name=text)


# ---- Azure Icons

def archive(count):
    file = io.BytesIO()
    with zipfile.ZipFile(file, "w", zipfile.ZIP_DEFLATED) as folder:
        for number in range(count):
            folder.writestr(f"Azure/Icons/{'ai' if number % 2 else 'web'}/{number:05}-icon-service-Thing-{number:03}.svg", f"<svg><!--{number}--></svg>")
        folder.writestr("Azure/FAQ.pdf", "x")
        folder.writestr("../../evil.svg", "<svg/>")
    return file.getvalue()


def test_azure_icons_need_an_agreement(data):
    answers = [(500, ""), (404, ""), (200, "no zip"), (200, archive(130))]

    def routes(method, url, query, headers, body):
        assert (method, url) == ("GET", "arch-center.azureedge.net/icons/Azure_Public_Service_Icons_V25.zip")
        return answers.pop(0)
    with web(routes) as (origin, seen), port_of("azure-icons", data, origin, open=True, files=True) as port:
        session, view = port.open("azure-icons")
        assert not seen and "architecture diagrams" in markdown(view)
        do(port, session, view, "Read Microsoft's Terms")
        assert calls(port, "open")[0]["target"] == "https://learn.microsoft.com/en-us/azure/architecture/icons/"
        for reason in ["500", "no longer offers", "could not be read"]:
            do(port, session, view, "Agree and Load Icons", error=reason)
        view = do(port, session, view, "Agree and Load Icons")
        assert len(titles(view, "Grid.Item")) == 60 and view["root"]["props"]["pagination"] == {"hasMore": True} and view["root"]["props"]["columns"] == 5
        assert items(view, "Grid.Item")[0]["content"]["source"].startswith("data:image/svg+xml;base64,")
        assert len(titles(more(port, session), "Grid.Item")) == 120
        view = more(port, session)
        assert len(titles(view, "Grid.Item")) == 130 and "pagination" not in view["root"]["props"]
        assert titles(port.search(session, "WEB thing 004"), "Grid.Item") == ["Thing 004"] and empty(port.search(session, "👋"), "Grid") == "No Icons Found"
        view = choose(port, session, port.search(session, ""), "8")
        assert view["root"]["props"]["columns"] == 8
        reply = port.act(session, action(view, "Copy Icon", items(view, "Grid.Item")[0]))
        path = Path(calls(port, "files")[0]["paths"][0])
        assert "Copied" in said(reply) and path.read_text() == "<svg><!--1--></svg>" and path.is_relative_to(port.data)
        assert not list(Path(data).rglob("evil.svg")) and len(seen) == 4
    # The icons and the size stay, also without a network.
    with port_of("azure-icons", data, files=RuntimeError("busy")) as port:
        session, view = port.open("azure-icons")
        assert view["root"]["props"]["columns"] == 8
        port.act(session, action(view, "Copy Icon", items(view, "Grid.Item")[0]), error="busy")


if __name__ == "__main__":
    run(globals())
