"""Protocol tests for the productivity-01 lane. Run through tools/verify.py.

Nothing real is touched: the browser tab, the Downloads folder, SoX and whisper-cli are stand-ins,
and every request goes to a local server."""
import json
import os
from pathlib import Path
import struct
import sys
import time
from urllib.parse import parse_qs

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
import harness  # noqa: E402
from harness import Port, action, items, nodes, run, titles, windows_only  # noqa: E402

BINS = sys.argv[1]
KEY = "TEST-KEY-0123456789"
DOWN = (500, "oops")
SSE = {"Content-Type": "text/event-stream"}
NAMES = {"open": "host.shell.open", "copy": "host.clipboard.write", "read": "host.clipboard.read",
         "paste": "host.clipboard.pasteText", "paste_rich": "host.clipboard.paste", "select": "host.selection.read",
         "settings": "host.settings.open", "ai": "host.ai.ask", "confirm": "host.dialog.confirm", "reveal": "host.shell.reveal"}
NOTHING = RuntimeError("No text is selected in the focused application")
YES, NO = {"response": 1}, {"response": 0}


# ---- Helpers

def web(routes):
    """The fixture server, with header names in lower case for `routes`."""
    return harness.web(lambda method, host, path, raw, headers, body: routes(
        method, host + path, parse_qs(raw), {k.lower(): v for k, v in headers.items()}, json.loads(body or b"null")))


def port_of(slug, data, origin=None, env=None, **effects):
    # Without a stand-in there is no browser tab and no Downloads folder.
    clean = {"TEZBAR_PORT_FIXTURE_DOWNLOADS": str(Path(data) / "no-downloads")}
    port = Port(BINS, LANE, slug, data, {NAMES.get(name, name): effect for name, effect in effects.items()},
                origin or "http://127.0.0.1:9", clean | (env or {}))
    if "TEZBAR_PORT_FIXTURE_TAB" not in (env or {}):
        port.env.pop("TEZBAR_PORT_FIXTURE_TAB", None)
    return port


def markdown(view):
    return view["root"]["props"]["markdown"]


def words(view):
    """The markdown without the backslashes that keep it plain."""
    return markdown(view).replace("\\", "")


def buttons(view, item=None):
    ids = (item or view["root"]["props"])["actionIds"]
    return [next(a["title"] for a in view["actions"] if a["id"] == i) for i in ids]


def labels(root):
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(root) if n["type"].endswith("Metadata.Label")}


def fields(view):
    """The form fields by their name without the number behind it."""
    found = [n["props"] for n in nodes(view["root"]) if n["type"].startswith("Form.") and n["props"].get("id")]
    return {p["id"].rsplit("-", 1)[0]: p for p in found}


def filled(view, **changes):
    """What the app sends for a form: the values it shows, with changes."""
    known = fields(view)
    assert set(changes) <= set(known), (set(changes), set(known))
    values = {name: changes.get(name, p.get("defaultValue") or "") for name, p in known.items()}
    return {known[name]["id"]: value for name, value in values.items()}


def submit(port, session, view, button, error=None, **changes):
    return port.act(session, action(view, button), error=error, **filled(view, **changes))


def dropdown(view):
    """The menu beside the search bar."""
    return view["root"]["props"]["searchBarAccessory"]


def row(view, title):
    return next(i for i in items(view) if i["title"] == title)


def detail(view, title):
    node = next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == title)
    return node["children"][0]["props"]["markdown"]


def texts(item):
    return [a["text"] for a in item.get("accessories") or []]


def notice(view):
    return " ".join(e.get("title") or "" for e in view.get("effects") or [])


def calls(port, name):
    return [params for method, params in port.calls if method == NAMES.get(name, name)]


def finished(view):
    return not view["root"]["props"].get("isLoading")


def until(port, session, check=finished, seconds=20):
    """Redraws like the app does after `invalidate`, until the view satisfies `check`."""
    end = time.monotonic() + seconds
    while True:
        view = port.refresh(session)
        if view.get("mode") == "view" and check(view):
            return view
        assert time.monotonic() < end, f"Never reached: {json.dumps(view)[:1500]}"
        time.sleep(0.05)


def private(port, *views, secret=KEY):
    """The secret is in no view and in no file."""
    for view in views:
        assert secret not in json.dumps(view), "secret in a view"
    for path in port.data.rglob("*"):
        if path.is_file():
            assert secret.encode() not in path.read_bytes(), path


def chat(text, model="served-model", finish="stop", **more):
    """An answer of a chat completions service."""
    return 200, {"model": model, "choices": [{"message": {"content": text}, "finish_reason": finish}], **more}


def chat_stream(*pieces, end=True):
    events = [{"model": "served-model", "choices": [{"delta": {"content": p}}]} for p in pieces]
    if end:
        events += [{"choices": [{"delta": {}, "finish_reason": "stop"}]},
                   {"choices": [], "usage": {"prompt_tokens": 1200, "completion_tokens": 3, "total_tokens": 1203}}]
    return 200, "".join(f"data: {json.dumps(e, ensure_ascii=False)}\n\n" for e in events) + ("data: [DONE]\n\n" if end else ""), SSE


def replies(*answers):
    """Gives one answer after the other, the last one again and again. Keeps the requests."""
    seen = []

    def routes(method, url, query, headers, body):
        seen.append({"method": method, "url": url, "query": query, "headers": headers, "body": body})
        return answers[min(len(seen), len(answers)) - 1]
    return routes, seen


# ---- All commands

def test_missing_keys_are_explained_before_any_request(data):
    views = {"openai-gpt": ["ai"], "claude": ["ask"], "browser-ai": ["ask", "inspect", "youtube", "custom"]}
    routes, seen = replies(DOWN)
    with web(routes) as (origin, _):
        for slug, commands in views.items():
            with port_of(slug, data / slug, origin, settings=True) as port:
                for command in commands:
                    session, view = port.open(command, arguments={"query": "x"})
                    assert "settings" in words(view) and buttons(view)[0] == "Open Settings", view
                    port.act(session, action(view, "Open Settings"))
                    _, view = port.open(command, arguments={"query": "x"}, preferences={"openAiApiKey": "ключ", "apiKey": "ключ", "apikey": "ключ"})
                    assert "characters it cannot have" in words(view)
                assert len(calls(port, "settings")) == len(commands)
    assert seen == []


def test_commands_without_a_view_act_only_once(data):
    tried = set()
    page = (200, "<title>T</title><p>Text</p>", {"Content-Type": "text/html"})
    routes, seen = replies(page)
    downloads = data / "Downloads"
    downloads.mkdir()
    env = {"TEZBAR_PORT_FIXTURE_TAB": "https://site.example/a", "TEZBAR_PORT_FIXTURE_DOWNLOADS": str(downloads)}
    arguments = {"phone": "+1 555 0100", "username": "durov"}
    with web(routes) as (origin, _):
        for slug in ["texts", "browser-ai", "markdown-to-rich-text", "prompt-stash"]:
            with port_of(slug, data / slug, origin, env, read="*a*", copy=True, open=True, paste_rich=True, select=NOTHING) as port:
                if slug == "prompt-stash":
                    session, view = port.open("index")
                    form = port.act(session, action(view, "Create Prompt"))
                    submit(port, session, form, "Create Prompt", title="Title", content="Long enough text")
                for command in [c["name"] for c in port.manifest["commands"] if c["mode"] == "no-view"]:
                    # `open` closes such a command at once, and must find no second host call then.
                    before = len(port.calls), len(seen) + len(list(downloads.iterdir()))
                    port.open(command, arguments=arguments, preferences={"apikey": KEY})
                    made = [method for method, _ in port.calls[before[0]:]]
                    assert len(made) == len(set(made)), (command, made)
                    other = len(seen) + len(list(downloads.iterdir())) - before[1]
                    assert other == (command in ("content", "export-prompts")), (command, other)
                    tried.add((slug, command))
    manifests = [json.loads(path.read_text(encoding="utf-8")) for path in LANE.glob("*/extension.json")]
    assert tried == {(m["slug"], c["name"]) for m in manifests for c in m["commands"] if c["mode"] == "no-view"}


# ---- Texts

def test_texts_opens_chats(data):
    with port_of("texts", data, open=True) as port:
        port.open("whatsapp", arguments={"phone": "+7 (701) 555-01-02"})
        port.open("telegram", arguments={"username": "@durov"})
        assert [c["target"] for c in calls(port, "open")] == ["https://api.whatsapp.com/send?phone=77015550102", "https://t.me/durov"]
        port.open("whatsapp", arguments={"phone": "555&text=hi"}, error="phone number")
        port.open("telegram", arguments={"username": "a/../b"}, error="username")
        assert len(calls(port, "open")) == 2


def test_texts_starts_a_mail(data):
    with port_of("texts", data, open=True) as port:
        session, view = port.open("mail", arguments={"address": "a+b@example.com"})
        assert titles(view)[:2] == ["Default Mail App", "Gmail"]
        port.act(session, action(view, "Write Email", row(view, "Default Mail App")))
        port.act(session, action(view, "Write Email", row(view, "Gmail")))
        app, gmail = [c["target"] for c in calls(port, "open")]
        assert app == "mailto:a%2Bb%40example.com" and gmail.startswith("https://mail.google.com/") and gmail.endswith("to=a%2Bb%40example.com")
        port.open("mail", arguments={"address": "a@b.co\nBcc:x@y.zz"}, error="email address")
    with port_of("texts", data, open=False) as port:
        session, view = port.open("mail", arguments={"address": "a@b.co"})
        port.act(session, action(view, "Write Email"), error="could not open")


# ---- Markdown to Rich Text

def test_markdown_is_pasted_as_rich_text(data):
    with port_of("markdown-to-rich-text", data, read={"text": "# Привет\n\n**a** <script>x</script>"}, copy=True, paste_rich=True) as port:
        port.open("index")
        (method, rich), (last, _) = port.calls[1:]
        assert (method, last) == (NAMES["copy"], NAMES["paste_rich"])
        assert "<h1>Привет</h1>" in rich["html"] and "<strong>a</strong>" in rich["html"] and "<script" not in rich["html"]
        assert rich["text"].startswith("Привет\n\na ")
    with port_of("markdown-to-rich-text", data, read="  ") as port:
        port.open("index", error="no text on the clipboard")
    with port_of("markdown-to-rich-text", data, read="a", copy=True, paste_rich=RuntimeError("no window")) as port:
        port.open("index", error="is on the clipboard")


# ---- UniTex

def test_unitex_converts_while_typing(data):
    with port_of("unitex", data, copy=True) as port:
        session, view = port.open("index")
        port.act(session, action(view, "Copy Text"), error="Type some LaTeX", input=" ")
        live = next(p for p in items(view, "Form.TextArea"))["actionId"]
        view = port.act(session, live, value="\\alpha^2 + x_1")
        assert items(view, "Form.Description")[0]["text"] == "α² + x₁"
        port.act(session, action(view, "Copy Text"), input="\\alpha^2 + x_1")
        port.act(session, action(view, "Copy Input Text"), input="\\alpha^2 + x_1")
        assert [c["text"] for c in calls(port, "copy")] == ["α² + x₁", "\\alpha^2 + x_1"]


# ---- OpenAI GPT

GPT = {"openAiApiKey": KEY}


def test_openai_answers_and_goes_on(data):
    routes, seen = replies(chat_stream("При", "вет ![x](https://evil.example/p)"), chat("Again"))
    with web(routes) as (origin, _), port_of("openai-gpt", data, origin, copy=True, open=True) as port:
        session, view = port.open("ai", preferences=GPT)
        submit(port, session, view, "Send Prompt", error="Write a prompt")
        submit(port, session, view, "Send Prompt", error="Temperature must be", prompt="Hi", temperature="7")
        assert seen == []
        submit(port, session, view, "Send Prompt", prompt="Скажи привет", temperature="0.2")
        view = until(port, session)
        assert words(view) == "Привет ![x](https://evil.example/p)" and "![" not in markdown(view)
        assert labels(view["root"]) == {"Model": "served-model", "Prompt Tokens": "1,200", "Answer Tokens": "3", "Total Tokens": "1,203"}
        port.act(session, action(view, "Copy Answer"))
        assert calls(port, "copy") == [{"text": "Привет ![x](https://evil.example/p)"}]
        # The answer goes behind the prompt, in new fields.
        form = port.act(session, action(view, "Continue in the Prompt"))
        assert fields(form)["prompt"]["defaultValue"].startswith("Скажи привет\n\nПривет")
        assert fields(form)["temperature"]["defaultValue"] == "0.2"
        submit(port, session, form, "Send Prompt", other="gpt-4.1")
        assert markdown(until(port, session)) == "Again"
        private(port, view, form)
    first, second = seen
    assert (first["url"], first["headers"]["authorization"]) == ("api.openai.com/v1/chat/completions", f"Bearer {KEY}")
    assert first["body"]["model"] == "gpt-6-luna" and "temperature" not in first["body"]
    assert (second["body"]["model"], second["body"]["temperature"]) == ("gpt-4.1", 0.2)


def test_openai_examples_fill_the_form(data):
    with port_of("openai-gpt", data, open=True, settings=True) as port:
        session, view = port.open("ai", preferences=GPT)
        first = fields(view)["prompt"]["id"]
        view = port.act(session, action(view, "Example: Translate"))
        assert "Japanese" in fields(view)["prompt"]["defaultValue"] and fields(view)["temperature"]["defaultValue"] == "0.3"
        assert fields(view)["prompt"]["id"] != first, "the app would keep the old text"
        port.act(session, action(view, "Open More Examples"))
        port.act(session, action(view, "Change API Key"))
        assert calls(port, "open")[0]["target"].startswith("https://platform.openai.com/")


def test_openai_failures_are_readable_and_end(data):
    bad = [((401, {"error": {"message": f"Incorrect key {KEY}"}}), "rejected the API key"), (DOWN, "HTTP 500"),
           ((429, {"error": {"code": "insufficient_quota"}}), "no credit left"), ((200, "<html>"), "could not read"),
           ((404, {"error": {"message": "No model"}}), "No model"), (chat(""), "empty answer"),
           (chat_stream("Half", end=False), "before the answer was complete")]
    routes, seen = replies(*[answer for answer, _ in bad], chat("Fine"))
    with web(routes) as (origin, _), port_of("openai-gpt", data, origin) as port:
        session, view = port.open("ai", preferences=GPT)
        submit(port, session, view, "Send Prompt", prompt="Hi")
        for _, said in bad:
            view = until(port, session)
            assert said in words(view), words(view)
            private(port, view)
            port.act(session, action(view, "Try Again"))
        assert markdown(until(port, session)) == "Fine"
    assert len(seen) == len(bad) + 1


# ---- Prompt Stash

def test_prompt_stash_keeps_prompts(data):
    answers = [NO, YES]
    with port_of("prompt-stash", data, copy=True, select="Выделенный текст", confirm=lambda _: answers.pop(0)) as port:
        session, view = port.open("index")
        assert items(view, "List.EmptyView")[0]["title"] == "No prompts yet"
        form = port.act(session, action(view, "Create Prompt"))
        submit(port, session, form, "Create Prompt", error="at least 3", title="ab", content="Long enough text")
        view = submit(port, session, form, "Create Prompt", title="Перевод", content="Переведи **это** ![x](https://evil.example/p)", tags=["code"], favorite=True)
        assert "Prompt saved" in notice(view) and titles(view) == ["Перевод"]
        assert "!\\[x]" in detail(view, "Перевод")
        form = port.act(session, action(view, "Create Prompt"))
        view = submit(port, session, form, "Create Prompt", title="Second", content="Another long text")
        assert titles(view) == ["Second", "Перевод"]
        assert titles(port.search(session, "ПЕРЕВЕДИ")) == ["Перевод"]
        assert items(port.search(session, "zzz"), "List.EmptyView")[0]["title"] == "No prompt found"
        view = port.search(session, "")
        tag = dropdown(view)["props"]["actionId"]
        assert titles(port.act(session, tag, value="favorite")) == ["Перевод"]
        view = port.act(session, tag, value="all")
        port.act(session, action(view, "Copy Prompt", row(view, "Second")))
        assert calls(port, "copy") == [{"text": "Another long text"}]
        shown = port.act(session, action(view, "View Prompt", row(view, "Перевод")))
        assert [t["text"] for t in items(shown, "Detail.Metadata.TagList.Item")] == ["Code"]
        form = port.act(session, action(shown, "Edit Prompt"))
        assert fields(form)["title"]["defaultValue"] == "Перевод" and fields(form)["favorite"]["defaultValue"] is True
        view = submit(port, session, form, "Edit Prompt", title="Новый")
        assert titles(view) == ["Новый", "Second"]
        delete = action(view, "Delete Prompt", row(view, "Second"))
        assert port.act(session, delete)["mode"] == "unchanged"
        assert titles(port.act(session, delete)) == ["Новый"]
    with port_of("prompt-stash", data, select="Выделенный текст") as port:
        session, view = port.open("index", preferences={"autoInsertSelectedPrompt": True})
        assert titles(view) == ["Новый"], "prompts survive a restart"
        assert fields(port.act(session, action(view, "Create Prompt")))["content"]["defaultValue"] == "Выделенный текст"


def test_prompt_stash_moves_prompts_as_a_file(data):
    downloads = data / "Мои загрузки"
    downloads.mkdir()
    env = {"TEZBAR_PORT_FIXTURE_DOWNLOADS": str(downloads)}
    with port_of("prompt-stash", data / "one", env=env) as port:
        port.open("export-prompts", error="no prompts to export")
        session, view = port.open("index")
        form = port.act(session, action(view, "Create Prompt"))
        submit(port, session, form, "Create Prompt", title="Привет", content="Long enough text")
        _, reply = port.open("export-prompts")
        assert "1 prompt exported" in reply["message"]
    file, = downloads.iterdir()
    with port_of("prompt-stash", data / "two") as port:
        session, view = port.open("import-prompts")
        send = action(view, "Import Prompts")
        port.act(session, send, error="Choose a file")
        broken = downloads / "broken.json"
        broken.write_text("{", encoding="utf-8")
        port.act(session, send, error="not valid JSON", files=[str(broken)], strategy="skip")
        assert "1 added, 0 replaced, 0 skipped" in words(port.act(session, send, files=[str(file)], strategy="skip"))
        session, view = port.open("import-prompts")
        assert "0 added, 0 replaced, 1 skipped" in words(port.act(session, action(view, "Import Prompts"), files=[str(file)], strategy="skip"))
        assert titles(port.open("index")[1]) == ["Привет"]
    with port_of("prompt-stash", data / "one") as port:
        port.open("export-prompts", error="could not write into your Downloads")


# ---- Claude

CLAUDE = {"apiKey": KEY}
MODELS = 200, {"data": [
    {"id": "claude-opus-5-6", "display_name": "Claude Opus 5.6", "max_input_tokens": 1_000_000, "max_tokens": 128_000},
    {"id": "claude-haiku-4-5", "display_name": "Claude Haiku 4.5", "max_input_tokens": 200_000, "max_tokens": 64_000}], "has_more": False}


def said(*pieces, reason="end_turn", end=True):
    events = [{"type": "message_start", "message": {}}, {"type": "content_block_delta", "delta": {"type": "thinking_delta", "thinking": "hm"}}]
    events += [{"type": "content_block_delta", "delta": {"type": "text_delta", "text": p}} for p in pieces]
    if end:
        events += [{"type": "message_delta", "delta": {"stop_reason": reason}}, {"type": "message_stop"}]
    return 200, "".join(f"event: {e['type']}\ndata: {json.dumps(e)}\n\n" for e in events), SSE


def claude_of(*answers):
    """Lists models, and gives the answers to questions."""
    routes, seen = replies(*answers)
    return (lambda method, url, query, headers, body: MODELS if url.endswith("/v1/models") else routes(method, url, query, headers, body)), seen


def answered(port, session, title):
    return until(port, session, lambda v: finished(v) and title in titles(v))


def test_claude_talks_and_remembers(data):
    routes, seen = claude_of(said("При", "вет"), said("Two"), said("Three"))
    with web(routes) as (origin, _):
        with port_of("claude", data, origin, copy=True) as port:
            session, view = port.open("ask", preferences=CLAUDE)
            assert items(view, "List.EmptyView")[0]["title"] == "Ask Claude anything"
            view = port.search(session, "Скажи привет")
            view = port.act(session, action(view, "Get Answer"))
            view = answered(port, session, "Скажи привет")
            assert "Привет" in detail(view, "Скажи привет") and texts(row(view, "Скажи привет")) == ["#1"]
            port.act(session, action(view, "Copy Answer"))
            port.act(session, action(view, "Copy Question"))
            assert [c["text"] for c in calls(port, "copy")] == ["Привет", "Скажи привет"]
            assert "Answer saved" in notice(port.act(session, action(view, "Save Answer")))
            # The app cannot empty the search bar, so Enter on the same text must not ask again.
            assert "Get Answer" not in buttons(view, row(view, "Скажи привет"))
            view = port.search(session, "And two?")
            port.act(session, action(view, "Get Answer"))
            view = answered(port, session, "And two?")
            assert titles(view) == ["And two?", "Скажи привет"], "the newest turn is first"
            private(port, view)
        assert seen[0]["headers"]["x-api-key"] == KEY and seen[0]["url"] == "api.anthropic.com/v1/messages"
        body = seen[1]["body"]
        assert [m["content"] for m in body["messages"]] == ["Скажи привет", "Привет", "And two?"]
        assert (body["model"], body["system"], body["stream"]) == ("claude-opus-5-6", "You are a useful assistant", True)
        assert "temperature" not in body, "this model refuses a temperature"
        with port_of("claude", data, origin) as port:
            session, view = port.open("conversation", preferences=CLAUDE)
            assert titles(view) == ["And two?"] and texts(items(view)[0])[0] == "2 questions"
            view = port.act(session, action(view, "Continue Conversation"))
            assert titles(view) == ["And two?", "Скажи привет"]
            view = port.search(session, "Three?")
            port.act(session, action(view, "Get Answer"))
            view = answered(port, session, "Three?")
            assert len(seen[2]["body"]["messages"]) == 5
            view = port.act(session, view["root"]["props"]["backActionId"])
            assert view["root"]["props"]["navigationTitle"] == "Conversations"
            assert titles(port.search(session, "")) == ["Three?"]


def test_claude_failures_are_readable_and_end(data):
    error = {"type": "error", "error": {"type": "overloaded_error", "message": "busy"}}
    bad = [((401, {"type": "error", "error": {"type": "authentication_error", "message": KEY}}), "rejected the API key"),
           (DOWN, "having problems"), ((429, {}), "rate limit"), ((529, error), "overloaded"),
           ((200, "data: " + json.dumps(error) + "\n\n", SSE), "overloaded"), ((200, "<html>"), "could not read"),
           (said("Half", end=False), "before the answer was complete"), (said(reason="refusal"), "declined"),
           ((400, {"error": {"type": "invalid_request_error", "message": f"No credit for {KEY}"}}), "No credit for [hidden]")]
    routes, seen = claude_of(*[answer for answer, _ in bad], said("Fine"))
    with web(routes) as (origin, _), port_of("claude", data, origin) as port:
        session, view = port.open("ask", preferences=CLAUDE)
        view = port.search(session, "Hi")
        port.act(session, action(view, "Get Answer"))
        for _, words_ in bad:
            view = answered(port, session, "Hi")
            assert words_ in detail(view, "Hi").replace("\\", ""), detail(view, "Hi")
            assert texts(row(view, "Hi"))[0] == "Incomplete" and view["root"]["props"]["__hasServerSearch"]
            private(port, view)
            port.act(session, action(view, "Ask Again"))
        view = answered(port, session, "Hi")
        assert "Fine" in detail(view, "Hi") and len(titles(view)) == 1
    assert len(seen) == len(bad) + 1 and all(len(s["body"]["messages"]) == 1 for s in seen)


def test_claude_form_selection_and_whole_answers(data):
    whole = 200, {"content": [{"type": "thinking", "thinking": ""}, {"type": "text", "text": "Whole"}], "stop_reason": "max_tokens"}
    routes, seen = claude_of(whole)
    with web(routes) as (origin, _), port_of("claude", data, origin, select="Выделено") as port:
        session, form = port.open("ask", preferences=CLAUDE | {"isAutoLoad": True, "useStream": False})
        assert fields(form)["question"]["defaultValue"] == "Выделено"
        submit(port, session, form, "Get Answer", error="Type a question", question=" ")
        submit(port, session, form, "Get Answer")
        view = answered(port, session, "Выделено")
        assert "Whole" in detail(view, "Выделено") and "cut off" in detail(view, "Выделено")
        assert seen[0]["body"]["stream"] is False and seen[0]["body"]["max_tokens"] == 16000
    with port_of("claude", data / "b", select=NOTHING) as port:
        _, view = port.open("ask", preferences=CLAUDE | {"isAutoLoad": True})
        assert view["root"]["type"] == "List"
        _, view = port.open("ask", preferences=CLAUDE | {"isAutoFullInput": True})
        assert view["root"]["type"] == "Form"


def test_claude_keeps_what_arrived_when_it_is_closed(data):
    routes, _ = claude_of(said("Done"))
    with web(routes) as (origin, _), port_of("claude", data, origin) as port:
        session, view = port.open("ask", preferences=CLAUDE)
        view = port.search(session, "Quick")
        port.act(session, action(view, "Get Answer"))
        port.dispose(session)
        _, view = port.open("conversation", preferences=CLAUDE)
        assert titles(view) == ["Quick"]


def test_claude_lists_work_without_a_key(data):
    routes, _ = claude_of(said("Чай"), said("Кофе"))
    answers = [NO, YES, YES, YES, YES]
    with web(routes) as (origin, _), port_of("claude", data, origin, copy=True, confirm=lambda _: answers.pop(0)) as port:
        for command in ["saved", "history", "conversation"]:
            assert items(port.open(command)[1], "List.EmptyView")[0]["title"].startswith("No ")
        for question in ["One", "Two"]:
            session, view = port.open("ask", preferences=CLAUDE)
            view = port.search(session, question)
            port.act(session, action(view, "Get Answer"))
            answered(port, session, question)
        session, view = port.open("history")
        assert titles(view) == ["Two", "One"] and titles(port.search(session, "чай")) == ["One"]
        view = port.search(session, "")
        port.act(session, action(view, "Save Answer", row(view, "One")))
        delete = action(view, "Delete Answer", row(view, "Two"))
        assert port.act(session, delete)["mode"] == "unchanged"
        assert titles(port.act(session, delete)) == ["One"]
        session, view = port.open("saved")
        port.act(session, action(view, "Copy Answer"))
        assert calls(port, "copy") == [{"text": "Чай"}]
        assert titles(port.act(session, action(view, "Unsave Answer"))) == []
        session, view = port.open("conversation")
        view = port.act(session, action(view, "Pin Conversation", row(view, "One")))
        assert titles(view, "List.Section") == ["Pinned", "Recent"] and titles(view) == ["One", "Two"]
        assert titles(port.act(session, action(view, "Delete Conversation", row(view, "One")))) == ["Two"]
        assert titles(port.act(session, action(view, "Delete All Conversations"))) == []


def test_claude_models(data):
    table = 'name,prompt\n"Pirate, polite","Talk like a ""pirate"""\n'
    down = {"library": True}

    def routes(method, url, query, headers, body):
        if url.startswith("gist.githubusercontent.com/"):
            return DOWN if down["library"] else (200, table)
        if url.endswith("/v1/models"):
            return MODELS
        asked.append(body)
        return said("Arr")
    asked = []
    with web(routes) as (origin, _), port_of("claude", data, origin, confirm=YES) as port:
        session, view = port.open("model", preferences=CLAUDE)
        assert titles(view) == ["Default"] and "Delete Model" not in [a["title"] for a in view["actions"]]
        form = port.act(session, action(view, "Create Model"))
        submit(port, session, form, "Save Model", error="name")
        submit(port, session, form, "Save Model", error="from 1 to 64,000", name="X", option="claude-haiku-4-5", max_tokens="64001")
        # The library may be down. What was typed stays.
        view = submit(port, session, form, "Use a Library Prompt", name="Пират", option="claude-haiku-4-5", temperature="0.5", max_tokens="100")
        assert "could not be loaded" in items(view, "List.EmptyView")[0]["title"]
        down["library"] = False
        view = port.act(session, action(view, "Try Again"))
        assert titles(view) == ["Pirate, polite"]
        form = port.act(session, action(view, "Use This Prompt"))
        assert (fields(form)["prompt"]["defaultValue"], fields(form)["name"]["defaultValue"]) == ('Talk like a "pirate"', "Пират")
        view = submit(port, session, form, "Save Model", pinned=True)
        assert "Model saved" in notice(view) and titles(view, "List.Section") == ["Pinned", "Models"]
        own, view = port.open("ask", preferences=CLAUDE)
        menu = dropdown(view)["props"]["actionId"]
        choice = next(o["props"]["value"] for o in dropdown(view)["children"] if o["props"]["title"] == "Пират")
        port.act(own, menu, value=choice)
        view = port.search(own, "Hi")
        port.act(own, action(view, "Get Answer"))
        answered(port, own, "Hi")
        assert (asked[0]["model"], asked[0]["system"], asked[0]["temperature"], asked[0]["max_tokens"]) == ("claude-haiku-4-5", 'Talk like a "pirate"', 0.5, 100)
        session, view = port.open("model", preferences=CLAUDE)
        assert titles(port.act(session, action(view, "Delete Model"))) == ["Default"]


def test_claude_replaces_a_saved_model_that_was_retired(data):
    routes, seen = claude_of(said("Fine"))
    with web(routes) as (origin, _), port_of("claude", data, origin, confirm=YES) as port:
        session, view = port.open("model", preferences=CLAUDE)
        form = port.act(session, action(view, "Create Model"))
        submit(port, session, form, "Save Model", name="Old", option="claude-sonnet-4-20250514", temperature="0.5", max_tokens="100")
        own, view = port.open("ask", preferences=CLAUDE)
        choice = next(o["props"]["value"] for o in dropdown(view)["children"] if o["props"]["title"] == "Old")
        port.act(own, dropdown(view)["props"]["actionId"], value=choice)
        view = port.search(own, "Hi")
        port.act(own, action(view, "Get Answer"))
        view = answered(port, own, "Hi")
        assert "Fine" in detail(view, "Hi")
        assert seen[0]["body"]["model"] == "claude-sonnet-5-5" and "temperature" not in seen[0]["body"]


# ---- Browser AI

BROWSER = {"apikey": "gsk_" + KEY, "model": "a-model"}
PAGE = (200, "<html><head><title>Чай &amp; Кофе</title><script>evil()</script></head><body><nav>Menu</nav><main><h1>Tea</h1><p>"
        + "Green tea. " * 40 + "</p></main></body></html>", {"Content-Type": "text/html; charset=utf-8"})


def site(*answers, page=PAGE):
    """A website, and a model that gives the answers."""
    routes, seen = replies(*answers)
    pages = []

    def both(method, url, query, headers, body):
        if url.startswith("site.example/"):
            pages.append(url)
            return page(len(pages)) if callable(page) else page
        return routes(method, url, query, headers, body)
    return both, seen, pages


TAB = {"TEZBAR_PORT_FIXTURE_TAB": "https://site.example/tea"}


def test_browser_content_is_copied(data):
    routes, _, _ = site(DOWN, page=lambda n: [(403, "no"), (200, "%PDF", {"Content-Type": "application/pdf"}), PAGE][n - 1])
    with web(routes) as (origin, _), port_of("browser-ai", data, origin, TAB, copy=True) as port:
        port.open("content", preferences=BROWSER, error="sign-in")
        port.open("content", preferences=BROWSER, error="not a web page")
        port.open("content", preferences=BROWSER)
        text = calls(port, "copy")[0]["text"]
        assert "# Tea" in text and "Green tea." in text and "Menu" not in text and "evil" not in text
    with port_of("browser-ai", data) as port:
        port.open("content", preferences=BROWSER, error="No open web page was found")


def test_browser_question_with_other_settings(data):
    routes, seen, pages = site(chat_stream("Yes"), chat("Warm"), chat("Other"))
    with web(routes) as (origin, _), port_of("browser-ai", data, origin, TAB, copy=True, paste=True) as port:
        session, view = port.open("ask", preferences=BROWSER, arguments={"query": "Это чай?"})
        view = until(port, session)
        assert markdown(view) == "Yes"
        assert labels(view["root"]) == {"Page": "Чай & Кофе", "Address": "https://site.example/tea", "Model": "a-model", "Temperature": "0.5",
                                        "Prompt Tokens": "1,200", "Answer Tokens": "3", "Total Tokens": "1,203"}
        port.act(session, action(view, "Copy Answer"))
        port.act(session, action(view, "Paste Answer"))
        port.act(session, action(view, "Copy Page Content"))
        assert calls(port, "paste") == [{"text": "Yes"}] and "# Tea" in calls(port, "copy")[1]["text"]
        port.act(session, action(view, "Try Again with Temperature 1.5"))
        view = until(port, session)
        assert markdown(view) == "Warm" and labels(view["root"])["Temperature"] == "1.5"
        form = port.act(session, action(view, "Use Another Model"))
        submit(port, session, form, "Ask This Model", model="b-model")
        view = until(port, session)
        assert markdown(view) == "Other" and labels(view["root"])["Model"] == "b-model"
        private(port, view)
    assert len(pages) == 1, "the page is loaded once"
    first = seen[0]
    assert (first["url"], first["headers"]["authorization"]) == ("api.groq.com/openai/v1/chat/completions", "Bearer gsk_" + KEY)
    assert first["body"]["messages"][0] == {"role": "system", "content": "Это чай?"} and "Green tea" in first["body"]["messages"][1]["content"]
    assert [(s["body"]["model"], s["body"]["temperature"]) for s in seen] == [("a-model", 0.5), ("a-model", 1.5), ("b-model", 1.5)]


def test_browser_failures_are_readable_and_end(data):
    pages = [DOWN, (404, ""), (200, "<div id=app></div>", {"Content-Type": "text/html"}), PAGE]
    bad = [((401, {"error": {"message": KEY}}), "rejected the API key"), ((402, {}), "credit is used up"), ((429, {}), "limiting"), (DOWN, "HTTP 500")]
    routes, seen, loaded = site(*[a for a, _ in bad], chat("Fine"), page=lambda n: pages[min(n, len(pages)) - 1])
    with web(routes) as (origin, _), port_of("browser-ai", data, origin, TAB) as port:
        session, _ = port.open("ask", arguments={"query": "x"}, preferences=BROWSER | {"apikey": "sk-or-v1-" + KEY, "model_ask": "own-model"})
        for said_ in ["HTTP 500", "does not exist", "no text of its own"]:
            view = until(port, session)
            assert said_ in words(view), words(view)
            port.act(session, action(view, "Try Again"))
        for _, said_ in bad:
            view = until(port, session)
            assert said_ in words(view), words(view)
            private(port, view)
            port.act(session, action(view, "Try Again"))
        assert markdown(until(port, session)) == "Fine"
        session, _ = port.open("inspect", preferences=BROWSER)
        until(port, session)
    assert len(loaded) == 5 and len(seen) == 6
    assert (seen[0]["url"], seen[0]["body"]["model"]) == ("openrouter.ai/api/v1/chat/completions", "own-model")
    assert "<script>evil()</script>" in seen[-1]["body"]["messages"][1]["content"], "inspect reads the HTML"


def test_browser_page_can_be_typed(data):
    routes, seen, pages = site(chat("Fine"))
    with web(routes) as (origin, _), port_of("browser-ai", data, origin, settings=True) as port:
        _, view = port.open("custom", preferences=BROWSER)
        assert "Write your prompt first" in words(view) and buttons(view)[0] == "Open Settings"
        session, form = port.open("custom", preferences=BROWSER | {"prompt_custom": "Translate", "enableStreaming": False})
        assert "No open web page" in items(form, "Form.Description")[0]["text"]
        submit(port, session, form, "Continue", error="address of a web page", address="file:///etc/passwd")
        submit(port, session, form, "Continue", address="site.example/typed")
        assert markdown(until(port, session)) == "Fine"
    assert pages == ["site.example/typed"] and (seen[0]["body"]["stream"], seen[0]["body"]["temperature"]) == (False, 1.0)


def test_browser_youtube_uses_the_captions(data):
    base = "https://www.youtube.com/api/timedtext?v=abcDEF_-123&lang=en&fmt=srv3"
    player = {"videoDetails": {"title": "Tea talk"}, "captions": {"playerCaptionsTracklistRenderer": {"captionTracks": [
        {"baseUrl": base, "languageCode": "en", "kind": "asr"}]}}}
    stages = [(200, {"playabilityStatus": {"status": "OK"}}), (200, player)]
    seen = []

    def routes(method, url, query, headers, body):
        seen.append((url, query, body))
        if url == "www.youtube.com/youtubei/v1/player":
            return stages.pop(0)
        if url == "www.youtube.com/api/timedtext":
            return 200, {"events": [{"segs": [{"utf8": "Hello"}, {"utf8": " tea"}]}]}
        return chat("## Summary")
    env = {"TEZBAR_PORT_FIXTURE_TAB": "https://www.youtube.com/watch?v=abcDEF_-123"}
    with web(routes) as (origin, _), port_of("browser-ai", data, origin, env) as port:
        session, _ = port.open("youtube", preferences=BROWSER)
        view = until(port, session)
        assert "no captions" in words(view)
        port.act(session, action(view, "Try Again"))
        view = until(port, session)
        assert markdown(view) == "## Summary" and labels(view["root"])["Page"] == "Tea talk"
        form = port.act(session, action(view, "Enter Another Address"))
        submit(port, session, form, "Continue", error="YouTube video", address="https://example.com")
    assert seen[-2][1]["fmt"] == ["json3"] and seen[-1][2]["messages"][1]["content"] == "Hello tea"


# ---- Whisper Dictation

LOUD = "import struct; sound = struct.pack('<1600h', *([9000, -9000] * 800))"
SOX = f"""{LOUD}
import time
for _ in range(6000):
    sys.stdout.buffer.write(sound)
    sys.stdout.buffer.flush()
    time.sleep(0.02)
"""
WHISPER = """import shutil
wav = sys.argv[sys.argv.index('-f') + 1]
shutil.copy(wav, HERE + '/heard.wav')
sys.stdout.buffer.write(' Привет, мир.\\n [BLANK_AUDIO]\\n'.encode())
"""


def programs(data, sox=SOX, whisper=WHISPER):
    """Stand-ins for sox and whisper-cli. Returns the preferences and a function that lists the starts."""
    folder = data / "tools with space"
    folder.mkdir(exist_ok=True)
    log = folder / "log"
    preferences = {}
    for name, source, preference in [("sox", sox, "soxExecutablePath"), ("whisper-cli", whisper, "whisperExecutable")]:
        script = folder / f"{name}.py"
        script.write_text(f"import json, sys\nHERE = {str(folder)!r}\nwith open({str(log)!r}, 'a') as log:\n"
                          f"    log.write(json.dumps([{name!r}, *sys.argv[1:]]) + chr(10))\n{source}\n", encoding="utf-8")
        program = folder / (name + (".cmd" if os.name == "nt" else ""))
        program.write_text(f'@"{sys.executable}" -IB "{script}" %*\n' if os.name == "nt"
                           else f'#!/bin/sh\nexec "{sys.executable}" -IB "{script}" "$@"\n', encoding="utf-8")
        program.chmod(0o755)
        preferences[preference] = str(program)
    model = data / "own model.bin"
    model.write_bytes(b"lmgg")
    preferences["modelPath"] = str(model)
    return preferences, lambda: [json.loads(line) for line in log.read_text(encoding="utf-8").splitlines()] if log.exists() else []


def titled(text):
    return lambda view: text in markdown(view) if view["root"]["type"] == "Detail" else False


def recorded(view):
    """At least a second is recorded. A busy computer can skip the first redraws."""
    return view["root"]["type"] == "Detail" and "Recording" in markdown(view) and "Recording 0:00" not in markdown(view)


def is_form(view):
    return view["root"]["type"] == "Form"


def speak(port, session):
    """Waits until a second is recorded, then stops."""
    view = until(port, session, recorded)
    port.act(session, action(view, "Stop and Transcribe"))


def test_dictation_is_transcribed_and_kept(data):
    preferences, started = programs(data)
    with port_of("whisper-dictation", data, copy=True, paste=True, confirm=YES) as port:
        session, view = port.open("dictate-simple", preferences=preferences | {"defaultAction": "copy", "aiRefinementMethod": "raycast"})
        speak(port, session)
        view = until(port, session, is_form)
        assert fields(view)["text"]["defaultValue"] == "Привет, мир." and "Copied" in items(view, "Form.Description")[0]["text"]
        assert calls(port, "copy") == [{"text": "Привет, мир."}] and calls(port, "ai") == []
        assert port.refresh(session)["mode"] == "unchanged", "a new drawing could disturb what is typed"
        submit(port, session, view, "Copy and Paste Text", text="Changed")
        assert calls(port, "copy")[-1] == calls(port, "paste")[-1] == {"text": "Changed"}
        port.dispose(session)
        session, view = port.open("dictation-history")
        assert titles(view) == ["Привет, мир."] and titles(port.search(session, "zzz")) == []
        view = port.search(session, "МИР")
        port.act(session, action(view, "Paste Text"))
        assert calls(port, "paste")[-1] == {"text": "Привет, мир."}
        assert titles(port.act(session, action(view, "Delete Dictation"))) == []
    sox, whisper = started()
    assert sox[-1] == "-" and sox[sox.index("-r") + 1] == "16000"
    assert whisper[1:3] == ["-m", preferences["modelPath"]] and whisper[-4:] == ["-l", "auto", "-nt", "-np"]
    heard = (data / "tools with space" / "heard.wav").read_bytes()
    assert heard[:4] == b"RIFF" and struct.unpack("<I", heard[24:28])[0] == 16000 and len(heard) - 44 >= 32000
    assert not list(data.glob("dictation-*")), "the recording is deleted"


def test_dictation_setup_and_failures_are_explained(data):
    preferences, started = programs(data, sox="sys.exit('sox FAIL formats: no default audio device')")
    gone = str(data / "gone")
    with port_of("whisper-dictation", data, settings=True) as port:
        for name, said_ in [("soxExecutablePath", "SoX was not found"), ("whisperExecutable", "whisper-cli was not found"), ("modelPath", "model is missing")]:
            _, view = port.open("dictate", preferences=preferences | {name: gone})
            assert said_ in words(view) and "Open Settings" in buttons(view)
        assert started() == []
        _, view = port.open("dictate", preferences=preferences | {"modelPath": ""})
        assert buttons(view)[0] == "Download a Model"
        session, _ = port.open("dictate", preferences=preferences)
        view = until(port, session, titled("did not work"))
        assert "no default audio device" in words(view)
        # A repaired microphone, but whisper fails. The recording stays usable.
        programs(data, whisper="sys.exit('failed to load model')")
        port.act(session, action(view, "Dictate Again"))
        speak(port, session)
        view = until(port, session, titled("did not work"))
        assert "failed to load model" in words(view) and buttons(view)[0] == "Transcribe Again"
        programs(data)
        port.act(session, action(view, "Transcribe Again"))
        assert fields(until(port, session, is_form))["text"]["defaultValue"] == "Привет, мир."
    assert [call[0] for call in started()] == ["sox", "sox", "whisper-cli", "whisper-cli"]


def test_silence_and_cancelling_save_nothing(data):
    silent = SOX.replace("9000, -9000", "0, 0")
    preferences, started = programs(data, sox=silent)
    with port_of("whisper-dictation", data) as port:
        session, _ = port.open("dictate-simple", preferences=preferences)
        speak(port, session)
        view = until(port, session, titled("did not work"))
        assert "recording is silent" in words(view)
        programs(data)
        view = port.act(session, action(view, "Dictate Again"))
        view = until(port, session, recorded)
        view = port.act(session, action(view, "Cancel"))
        assert "Dictation cancelled" in words(view)
        view = port.act(session, action(view, "View History"))
        assert items(view, "List.EmptyView")[0]["title"] == "No dictations yet"
    assert [call[0] for call in started()] == ["sox", "sox"]


def test_dictation_is_refined_with_the_chosen_prompt(data):
    preferences, _ = programs(data)
    routes, seen = replies(chat("<think>hm</think>- Привет"), DOWN)
    server = preferences | {"aiRefinementMethod": "ollama", "ollamaEndpoint": "http://ai.example:11434/v1/", "ollamaApiKey": KEY}
    with web(routes) as (origin, _), port_of("whisper-dictation", data, origin, ai={"text": "Refined"}) as port:
        session, view = port.open("dictate-with-prompt", preferences=server)
        assert titles(view)[0] == "Email Format" and "Active" in texts(items(view)[0])
        port.act(session, action(view, "Dictate with This Prompt", row(view, "Bullet Points")))
        speak(port, session)
        view = until(port, session, is_form)
        assert fields(view)["text"]["defaultValue"] == "- Привет"
        # When refining fails, the spoken text is still there.
        port.act(session, action(view, "Dictate Again"))
        speak(port, session)
        view = until(port, session, is_form)
        assert fields(view)["text"]["defaultValue"] == "Привет, мир." and "HTTP 500" in items(view, "Form.Description")[0]["text"]
        private(port, view)
        session, view = port.open("dictate", preferences=server | {"aiRefinementMethod": "raycast", "promptBeforeDictation": True})
        assert "Dictate without AI" in buttons(view, items(view)[0])
        port.act(session, action(view, "Dictate with This Prompt"))
        speak(port, session)
        assert fields(until(port, session, is_form))["text"]["defaultValue"] == "Refined"
        assert calls(port, "ai")[0]["prompt"].endswith("Привет, мир.")
        _, view = port.open("dictate-with-prompt", preferences=preferences)
        assert "turned off" in words(view)
    assert (seen[0]["url"], seen[0]["headers"]["authorization"]) == ("ai.example/v1/chat/completions", f"Bearer {KEY}")
    system, user = seen[0]["body"]["messages"]
    assert "bullet points" in system["content"] and user == {"role": "user", "content": "Привет, мир."}


def test_prompts_are_configured(data):
    up = {"up": False}
    routes = lambda method, url, *_: (200, {}) if up["up"] and url == "localhost/v1/models" else (404, "")  # noqa: E731
    with web(routes) as (origin, _), port_of("whisper-dictation", data, origin, confirm=YES) as port:
        session, view = port.open("configure-ai", preferences={"aiRefinementMethod": "ollama"})
        assert texts(items(view)[0]) == ["Offline"] and len(items(view)) == 7
        up["up"] = True
        view = port.act(session, action(view, "Check Again"))
        assert texts(items(view)[0]) == ["Online"]
        form = port.act(session, action(view, "Create Prompt"))
        submit(port, session, form, "Save Prompt", error="name and a text", name="X")
        submit(port, session, form, "Save Prompt", error="one letter", name="X", prompt="Y", shortcut="ab")
        view = submit(port, session, form, "Save Prompt", name="Заметки", prompt="Сделай заметки", shortcut="N")
        assert "Prompt saved" in notice(view) and texts(row(view, "Заметки")) == ["n"]
        form = port.act(session, action(view, "Edit Prompt", row(view, "Bullet Points")))
        submit(port, session, form, "Save Prompt", error="already has this shortcut", shortcut="n")
        view = submit(port, session, form, "Save Prompt", name="Points")
        view = port.act(session, action(view, "Use This Prompt", row(view, "Заметки")))
        assert texts(row(view, "Заметки")) == ["Active", "n"]
        view = port.act(session, action(view, "Delete Prompt", row(view, "Заметки")))
        assert "Заметки" not in titles(view) and "Points" in titles(view) and "Active" in texts(row(view, "Email Format"))
        _, view = port.open("configure-ai")
        assert titles(view)[0] == "AI refinement is off"


def test_models_are_downloaded_completely_or_not_at_all(data):
    good = b"lmgg" + b"x" * 200_000
    routes, seen = replies(DOWN, (200, b"<html>"), (200, good))
    with web(routes) as (origin, _), port_of("whisper-dictation", data, origin, confirm=YES, reveal=True) as port:
        session, view = port.open("download-model")
        assert len(items(view)) == 10
        for said_ in ["HTTP 500", "not a Whisper model"]:
            port.act(session, action(view, "Download Model", row(view, "Tiny")))
            view = until(port, session)
            assert said_ in row(view, "Tiny")["subtitle"] and texts(row(view, "Tiny"))[0] == "Failed"
        folder = data / "whisper-models"
        assert list(folder.iterdir()) == []
        port.act(session, action(view, "Download Model", row(view, "Tiny")))
        view = until(port, session)
        assert texts(row(view, "Tiny")) == ["In use", "78 MB"] and (folder / "ggml-tiny.bin").read_bytes() == good
        port.act(session, action(view, "Show in Folder", row(view, "Tiny")))
        assert calls(port, "reveal")[0]["path"].endswith("ggml-tiny.bin")
        port.act(session, action(view, "Download Model", row(view, "Base")))
        view = until(port, session)
        assert texts(row(view, "Base"))[0] == "In use" and texts(row(view, "Tiny"))[0] == "Downloaded"
        view = port.act(session, action(view, "Delete Model", row(view, "Base")))
        assert texts(row(view, "Tiny"))[0] == "In use" and [f.name for f in folder.iterdir()] == ["ggml-tiny.bin"]
    assert seen[0]["url"] == "huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-tiny.bin"


@windows_only
def test_programs_are_found_in_the_program_folders(data):
    """With the preset paths. Only on Windows: on a Mac they could be the real programs."""
    programs(data)
    env = {"PATH": str(data / "tools with space")}
    with port_of("whisper-dictation", data, env=env) as port:
        session, view = port.open("dictate")
        assert "model is missing" in words(view) and buttons(view)[0] == "Download a Model"
        view = port.act(session, action(view, "Download a Model"))
        assert view["root"]["props"]["navigationTitle"] == "Whisper Models"
        view = port.act(session, view["root"]["props"]["backActionId"])
        assert "model is missing" in words(view)
        session, view = port.open("dictate", preferences={"modelPath": str(data / "own model.bin")})
        speak(port, session)
        assert fields(until(port, session, is_form))["text"]["defaultValue"] == "Привет, мир."


if __name__ == "__main__":
    run(globals())
