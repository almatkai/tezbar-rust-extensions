"""Protocol tests for the ai-b lane. Run through tools/verify.py."""
import base64
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import sys
from threading import Event, Thread
import time
from urllib.parse import parse_qs, urlsplit

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
import harness  # noqa: E402
from harness import Port, action, items, nodes, run, titles  # noqa: E402

BINS = sys.argv[1]
KEY = "TEST-KEY-0123456789"
DOWN = (500, "oops")
NAMES = {"open": "host.shell.open", "copy": "host.clipboard.write", "read": "host.clipboard.read",
         "paste": "host.clipboard.pasteText", "select": "host.selection.read", "settings": "host.settings.open",
         "ai": "host.ai.ask"}
NOTHING = RuntimeError("No text is selected in the focused application")


# ---- Helpers

def web(routes):
    """The fixture server, with header names in lower case for `routes`."""
    return harness.web(lambda method, host, path, raw, headers, body: routes(
        method, host + path, parse_qs(raw), {k.lower(): v for k, v in headers.items()}, json.loads(body or b"null")))


def port_of(slug, data, origin=None, **effects):
    return Port(BINS, LANE, slug, data, {NAMES.get(name, name): effect for name, effect in effects.items()},
                origin or "http://127.0.0.1:9")


def markdown(view):
    return view["root"]["props"]["markdown"]


def buttons(view, item=None):
    ids = (item or view["root"]["props"])["actionIds"]
    return [next(a["title"] for a in view["actions"] if a["id"] == i) for i in ids]


def labels(root):
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(root) if n["type"].endswith("Metadata.Label")}


def field(view, name):
    return next(n["props"] for n in nodes(view["root"]) if n["type"].startswith("Form.") and n["props"].get("id") == name)


def row(view, title):
    return next(i for i in items(view) if i["title"] == title)


def texts(item):
    return [a["text"] for a in item.get("accessories") or []]


def notice(view):
    return " ".join(e.get("title") or "" for e in view.get("effects") or [])


def calls(port, name):
    return [params for method, params in port.calls if method == NAMES.get(name, name)]


def finished(view):
    return not view["root"]["props"].get("isLoading")


def until(port, session, check=finished, seconds=15):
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


def chat(text, model="gpt-test", finish="stop"):
    """An answer of a chat completions service."""
    return 200, {"model": model, "choices": [{"message": {"content": text}, "finish_reason": finish}]}


def replies(*answers):
    """Gives one answer after the other, the last one again and again. Keeps the requests."""
    seen = []

    def routes(method, url, query, headers, body):
        seen.append({"method": method, "url": url, "query": query, "headers": headers, "body": body})
        return answers[min(len(seen), len(answers)) - 1]
    return routes, seen


# ---- Every command that needs a key says so, sends nothing, and leads to the settings

def test_missing_keys_are_explained_before_any_request(data):
    views = {
        "kagi-fastgpt": ["ask"], "mem0": ["add-memories", "get-memories", "search-memories"], "ai-humanizer": ["index"],
        "openrouter-quick-actions": ["summarize", "proofread", "custom"], "grammaring": ["fix-fact-text-input"],
        "explain-command": ["explain-command"], "cursor-costs": ["cursor-costs-list"],
    }
    silent = {"openrouter-quick-actions": ["proofread-no-ui", "execute"], "grammaring": ["fix-fact-text"],
              "ai-text-to-calendar": ["ai-text-to-calendar"], "cursor-costs": ["cursor-costs-menu"]}
    routes, seen = replies(DOWN)
    with web(routes) as (origin, _):
        for slug in views | silent:
            with port_of(slug, data / slug, origin, settings=True, select="text", read="text") as port:
                for command in views.get(slug, []):
                    session, view = port.open(command, arguments={"query": "x"})
                    assert "settings" in markdown(view) and buttons(view)[0] == "Open Settings", view
                    port.act(session, action(view, "Open Settings"))
                assert len(calls(port, "settings")) == len(views.get(slug, []))
                for command in silent.get(slug, []):
                    port.open(command, error="in the extension settings")
    assert seen == []


def test_a_key_that_no_header_can_carry_is_not_sent(data):
    routes, seen = replies(DOWN)
    with web(routes) as (origin, _), port_of("explain-command", data, origin) as port:
        _, view = port.open("explain-command", preferences={"token": "ключ"})
        assert "characters it cannot have" in markdown(view)
    assert seen == []


# ---- Kagi FastGPT

KAGI = {"apiKey": KEY}


def test_kagi_answers_with_references(data):
    routes, seen = replies((200, {"data": {"output": "Чай 【1】\n\n![x](https://evil.example/p)", "references": [
        {"title": "A <b>tea</b>", "snippet": "About &amp; more", "url": "https://tea.example/1"},
        {"title": "B", "snippet": "", "url": "https://tea.example/2"}]}}))
    with web(routes) as (origin, _), port_of("kagi-fastgpt", data, origin, copy=True) as port:
        session, view = port.open("ask", preferences=KAGI, arguments={"query": " Что пить? 👋 "})
        assert buttons(view) == ["Stop"] or finished(view)
        view = until(port, session)
        assert "Чай 【1】" in markdown(view) and "![" not in markdown(view)
        links = items(view, "Detail.Metadata.Link")
        assert [(x["title"], x["text"], x["target"]) for x in links] == [
            ("[1] A tea", "About & more", "https://tea.example/1"), ("[2] B", "https://tea.example/2", "https://tea.example/2")]
        assert labels(view["root"])["Question"] == "Что пить? 👋"
        port.act(session, action(view, "Copy Response"))
        port.act(session, action(view, "Copy References"))
        assert [c["text"][:6] for c in calls(port, "copy")] == ["Чай 【1", "https:"]
        assert calls(port, "copy")[1]["text"] == "https://tea.example/1, https://tea.example/2"
        private(port, view)
    assert len(seen) == 1
    assert (seen[0]["url"], seen[0]["headers"]["authorization"]) == ("kagi.com/api/v0/fastgpt", f"Bot {KEY}")
    assert seen[0]["body"] == {"query": "Что пить? 👋", "web_search": True, "cache": True}


def test_kagi_failures_are_readable_and_end(data):
    bad = [((401, {"error": [{"code": 2, "msg": "Bad token"}]}), "rejected the API key"), (DOWN, "HTTP 500"),
           ((429, "slow"), "rate limiting"), ((402, {"error": [{"msg": "Insufficient credit"}]}), "Insufficient credit"),
           ((200, "<html>"), "invalid JSON"), ((404, "x"), "could not find"), ((200, {"data": {"output": ""}}), "no answer")]
    routes, seen = replies(*[answer for answer, _ in bad], (200, {"data": {"output": "Fine"}}))
    with web(routes) as (origin, _), port_of("kagi-fastgpt", data, origin) as port:
        session, view = port.open("ask", preferences=KAGI, arguments={"query": "x"})
        for i, (_, words) in enumerate(bad):
            view = until(port, session)
            assert words in markdown(view).replace("\\", ""), markdown(view)
            assert buttons(view)[0] == ("Open Settings" if i == 0 else "Try Again")
            private(port, view)
            port.act(session, action(view, "Try Again"))
        view = until(port, session)
        assert markdown(view) == "Fine"
    assert len(seen) == len(bad) + 1


# ---- AI Humanizer

def test_humanizer_rewrites_and_keeps_the_text(data):
    routes, seen = replies(DOWN, (200, {"output": "Как *человек*\nLine 2"}))
    with web(routes) as (origin, _), port_of("ai-humanizer", data, origin, copy=True, paste=True) as port:
        session, view = port.open("index", preferences={"apiKey": KEY})
        assert field(view, "model")["defaultValue"] == "undetectable"
        port.act(session, action(view, "Humanize"), error="Paste the text", originalText="  ", model="undetectable")
        port.act(session, action(view, "Humanize"), originalText="Robot text", model="SEO Model")
        view = until(port, session)
        assert "HTTP 500" in markdown(view)
        # Back in the form nothing is lost.
        form = port.act(session, view["root"]["props"]["backActionId"])
        assert (field(form, "originalText")["defaultValue"], field(form, "model")["defaultValue"]) == ("Robot text", "SEO Model")
        port.act(session, action(form, "Humanize"), originalText="Robot text", model="SEO Model")
        view = until(port, session)
        assert markdown(view) == "Как \\*человек\\*  \nLine 2  " and labels(view["root"])["Model"] == "SEO"
        port.act(session, action(view, "Copy Humanized Text"))
        assert "Pasted" in notice(port.act(session, action(view, "Paste Humanized Text")))
        assert calls(port, "copy") == calls(port, "paste") == [{"text": "Как *человек*\nLine 2"}]
        private(port, view, form)
    assert seen[1]["body"] == {"text": "Robot text", "model": "SEO Model"}
    assert (seen[1]["url"], seen[1]["headers"]["authorization"]) == ("v1-humanizer.rephrasy.ai/api", f"Bearer {KEY}")


# ---- Explain Command

def test_explain_command_answers_and_recovers(data):
    routes, seen = replies((401, {"error": {"message": f"Incorrect key {KEY}"}}),
                           (429, {"error": {"code": "insufficient_quota", "message": "No money"}}), chat("## tar\nUnpacks"))
    with web(routes) as (origin, _), port_of("explain-command", data, origin, copy=True) as port:
        session, view = port.open("explain-command", preferences={"token": KEY})
        port.act(session, action(view, "Explain Command"), command="tar -xzf файл.tar.gz")
        view = until(port, session)
        assert "rejected the API key" in markdown(view) and buttons(view)[0] == "Open Settings"
        private(port, view)
        port.act(session, action(view, "Try Again"))
        view = until(port, session)
        assert "no credit left" in markdown(view)
        port.act(session, action(view, "Try Again"))
        view = until(port, session)
        assert markdown(view) == "## tar\nUnpacks"
        assert labels(view["root"]) == {"Command": "tar -xzf файл.tar.gz", "Model": "gpt-test"}
        port.act(session, action(view, "Copy Explanation"))
        assert calls(port, "copy") == [{"text": "## tar\nUnpacks"}]
    body = seen[2]["body"]
    assert seen[2]["url"] == "api.openai.com/v1/chat/completions"
    assert (body["model"], body["messages"][-1]) == ("gpt-6-luna", {"role": "user", "content": "tar -xzf файл.tar.gz"})
    assert "temperature" not in body


# ---- Grammaring

GRAMMAR = {"apiKey": KEY}


def test_grammaring_replaces_the_selection_or_the_clipboard(data):
    routes, seen = replies(chat("he doesn't know"), chat("Привет, мир"))
    with web(routes) as (origin, _):
        with port_of("grammaring", data, origin, select="  he dont know\n", paste=True) as port:
            _, reply = port.open("fix-fact-text", preferences=GRAMMAR)
            assert reply["message"] == "Text fixed" and calls(port, "paste") == [{"text": "  he doesn't know\n"}]
        with port_of("grammaring", data, origin, select=NOTHING, read="Привет мир", paste=True) as port:
            port.open("fix-fact-text", preferences=GRAMMAR)
            assert calls(port, "paste") == [{"text": "Привет, мир"}]
        with port_of("grammaring", data, origin, select=NOTHING, read="") as port:
            port.open("fix-fact-text", preferences=GRAMMAR, error="Select or copy some text")
    assert [s["body"]["messages"][1]["content"] for s in seen] == ["he dont know", "Привет мир"]
    assert seen[0]["body"]["model"] == "gpt-6-luna" and "temperature" not in seen[0]["body"]


def test_grammaring_never_pastes_a_failure(data):
    routes, _ = replies(DOWN, chat("he doesn", finish="length"), chat(""))
    with web(routes) as (origin, _), port_of("grammaring", data, origin, select="he dont") as port:
        for words in ["HTTP 500", "cut off", "empty answer"]:
            port.open("fix-fact-text", preferences=GRAMMAR, error=words)
        assert calls(port, "paste") == []


def test_grammaring_form_copies_and_recovers(data):
    routes, seen = replies(DOWN, chat("Fixed\n#tag"))
    with web(routes) as (origin, _), port_of("grammaring", data, origin, copy=True) as port:
        session, view = port.open("fix-fact-text-input", preferences=GRAMMAR | {"model": "gpt-5-mini"})
        port.act(session, action(view, "Fix Text"), textToProcess="Fixd\n#tag")
        view = until(port, session)
        assert "HTTP 500" in markdown(view) and calls(port, "copy") == []
        port.act(session, action(view, "Try Again"))
        view = until(port, session)
        assert markdown(view).startswith("Fixed  \n\\#tag") and "Copied to the clipboard" in markdown(view)
        assert calls(port, "copy") == [{"text": "Fixed\n#tag"}]
    # OpenAI switched gpt-5-mini off on 11 December 2026.
    assert [s["body"]["model"] for s in seen] == ["gpt-6.1-terra"] * 2


def test_a_model_that_is_gone_is_replaced_once(data):
    gone = (404, {"error": {"code": "model_not_found", "message": "The model does not exist"}})
    routes, seen = replies(gone, chat("ok"), gone)
    saved = GRAMMAR | {"model": "gpt-4o-mini"}  # The default of version 0.1.0.
    with web(routes) as (origin, _), port_of("grammaring", data, origin, select="a", paste=True) as port:
        port.open("fix-fact-text", preferences=saved)
        port.open("fix-fact-text", preferences=saved, error='OpenAI has no model "gpt-6-luna". Change "AI Model"')
    assert [s["body"]["model"] for s in seen] == ["gpt-4o-mini", "gpt-6-luna"] * 2
    typed = {"apiKey": KEY, "model": "gpt-99"}
    with web(routes) as (origin, _), port_of("ai-text-to-calendar", data, origin, select="Lunch") as port:
        port.open("ai-text-to-calendar", preferences=typed, error='OpenAI has no model "gpt-99". Change "Model Name"')
    assert [s["body"]["model"] for s in seen[4:]] == ["gpt-99"]


def test_openrouter_replaces_the_old_default(data):
    routes, seen = replies(chat("ok"))
    with web(routes) as (origin, _), port_of("openrouter-quick-actions", data, origin, select="a", paste=True) as port:
        port.open("execute", preferences={"apikey": KEY, "model": "google/gemini-2.5-flash"})
    assert [s["body"]["model"] for s in seen] == ["google/gemini-3.5-flash-lite"]


# ---- Commands without a view

def test_commands_without_a_view_act_only_once(data):
    event = {"title": "Lunch", "start_date": "20270105", "start_time": "", "end_date": "20270105", "end_time": ""}
    answers = {"ai-text-to-calendar": chat(json.dumps(event)), "commit-message-generator": (200, "Fix it"), "tokenizer": (200, ranks(199_998)),
               "openrouter-quick-actions": chat("ok"), "grammaring": chat("ok"), "fix-language": DOWN}
    keys = {"apiKey": KEY, "apikey": KEY, "tokenizer": "o200k_base"}
    tried = set()
    for slug, answer in answers.items():
        routes, seen = replies(answer)
        with web(routes) as (origin, _), port_of(slug, data / slug, origin, select="a b", read="a b", paste=True, copy=True, open=True) as port:
            for command in [c["name"] for c in port.manifest["commands"] if c["mode"] == "no-view"]:
                session, _ = port.open(command, preferences=keys)
                before = len(port.calls), len(seen)
                assert port.refresh(session)["mode"] == "unchanged"
                port.dispose(session)
                assert (len(port.calls), len(seen)) == before, command
                tried.add(command)
            port.open(command, preferences=keys)
            before = len(port.calls), len(seen)
        # The app also ends the sessions when it stops the extension.
        assert (len(port.calls), len(seen)) == before, slug
    manifests = [json.loads(path.read_text(encoding="utf-8")) for path in LANE.glob("*/extension.json")]
    assert tried == {c["name"] for m in manifests for c in m["commands"] if c["mode"] == "no-view"}


# ---- AI Text to Calendar

def test_calendar_opens_and_copies_an_event(data):
    event = {"title": "Обед с Ann", "start_date": "20270105", "start_time": "120000", "end_date": "20270105", "end_time": "",
             "details": "See https://x.example/?a=1&b=2", "location": "Café"}
    routes, seen = replies(chat(json.dumps(event)))
    with web(routes) as (origin, _), port_of("ai-text-to-calendar", data, origin, select="Lunch tomorrow", copy=True, open=True) as port:
        _, reply = port.open("ai-text-to-calendar", preferences={"apiKey": KEY, "language": "Russian"})
        assert "opened" in reply["message"]
        link = calls(port, "open")[0]["target"]
        assert calls(port, "copy") == [{"text": link}]
        parts = urlsplit(link)
        assert parts.netloc + parts.path == "calendar.google.com/calendar/render"
        assert {k: v[0] for k, v in parse_qs(parts.query).items()} == {
            "action": "TEMPLATE", "text": "Обед с Ann", "dates": "20270105T120000/20270105T140000",
            "details": "See https://x.example/?a=1&b=2", "location": "Café", "trp": "false"}
    body = seen[0]["body"]
    assert (body["model"], body["response_format"], body["messages"][1]["content"]) == ("gpt-6-luna", {"type": "json_object"}, "Lunch tomorrow")
    assert "Russian" in body["messages"][0]["content"]


def test_calendar_uses_the_own_service_and_explains_failures(data):
    routes, seen = replies((401, {}), DOWN, chat("No event here"), chat('{"title": "x", "start_date": ""}'))
    own = {"apiKey": KEY, "endpoint": "http://models.local:1234/v1/", "model": "gpt-4o-mini"}
    with web(routes) as (origin, _), port_of("ai-text-to-calendar", data, origin, select="Lunch") as port:
        for words in ["rejected the API key", "HTTP 500", "did not return an event", "No date"]:
            port.open("ai-text-to-calendar", preferences=own, error=words)
        assert calls(port, "open") == []
    # Another service may have a model of the same name, so it is never replaced.
    assert {(s["url"], s["body"]["model"]) for s in seen} == {("models.local/v1/chat/completions", "gpt-4o-mini")}
    with port_of("ai-text-to-calendar", data, select=NOTHING) as port:
        port.open("ai-text-to-calendar", preferences=own, error="No text is selected")


# ---- Citation Generator

def test_citation_is_made_copied_and_recovers(data):
    routes, seen = replies(DOWN, (200, {"title": "Tea", "websiteTitle": "News", "date": "2024-06-05", "url": "https://n.example/1",
                                        "creators": [{"creatorType": "author", "firstName": "Ada", "lastName": "Lovelace"}]}))
    with web(routes) as (origin, _), port_of("citation-generator", data, origin, copy=True, open=True) as port:
        session, view = port.open("generate-citation")
        port.act(session, action(view, "Generate Citation"), error="not the address", url="hello")
        port.act(session, action(view, "Generate Citation"), url="n.example/1")
        view = until(port, session)
        assert "HTTP 500" in markdown(view) and buttons(view) == ["Try Again", "Open formatically.com", "Cite Another Page"]
        port.act(session, action(view, "Open formatically.com"))
        assert calls(port, "open") == [{"target": "https://formatically.com/"}]
        port.act(session, action(view, "Try Again"))
        view = until(port, session)
        assert calls(port, "copy") == [{"text": 'Lovelace, Ada. "Tea." News, 5 June 2024, https://n.example/1.'}]
        assert "compare them with the page" in markdown(view)
        form = port.act(session, action(view, "Cite Another Page"))
        assert field(form, "url")["defaultValue"] == "https://n.example/1"
    assert [(s["url"], s["body"]) for s in seen] == [("formatically.com/api/website", {"url": "https://n.example/1"})] * 2


# ---- Commit Message Generator

def test_commit_message_is_copied_also_without_the_site(data):
    routes, seen = replies((200, "Fix the fix 👋\n"), DOWN, (200, "<html>login</html>"))
    with web(routes) as (origin, _), port_of("commit-message-generator", data, origin, copy=True) as port:
        _, reply = port.open("generate-random-commit-message")
        assert reply["message"] == "Copied: Fix the fix 👋" and calls(port, "copy") == [{"text": "Fix the fix 👋"}]
        for i in (1, 2):
            _, reply = port.open("generate-random-commit-message")
            text = calls(port, "copy")[i]["text"]
            assert "not reachable" in reply["message"] and reply["message"].endswith(text) and len(text) > 5
    assert seen[0]["url"] == "whatthecommit.com/index.txt"


# ---- AI Code Namer

THINGS = ["name-variable", "name-function", "name-class", "name-constant", "name-type", "name-file", "name-module", "name-enum", "name-folder"]


def test_code_namer_suggests_for_every_kind(data):
    with port_of("ai-code-namer", data, ai="activeUsers, UserList\nactive_users", copy=True, paste=True) as port:
        for i, command in enumerate(THINGS):
            thing = command.removeprefix("name-")
            session, view = port.open(command)
            assert items(view, "List.EmptyView")[0]["title"] == f"Name a {thing}"
            port.act(session, action(view, "Generate Names"), error="Describe")
            view = port.search(session, "users that are online сейчас")
            assert buttons(view)[0] == "Generate Names"
            port.act(session, action(view, "Generate Names"))
            view = until(port, session)
            assert titles(view) == ["activeUsers", "userList"]
            prompt = calls(port, "ai")[i]["prompt"]
            assert f"a {thing} in source code" in prompt and "users that are online сейчас" in prompt and "camelCase" in prompt
            port.dispose(session)


def test_code_namer_styles_actions_and_failures(data):
    answers = [RuntimeError("No provider is set up"), "I am sorry, I really cannot help you with that today", "active_users"]
    with port_of("ai-code-namer", data, ai=lambda _: answers.pop(0), copy=True, paste=True, settings=True) as port:
        session, _ = port.open("name-file", preferences={"defaultAction": "paste"})
        view = port.search(session, "who is online")
        port.act(session, action(view, "Generate Names"))
        view = until(port, session)
        empty = items(view, "List.EmptyView")[0]
        assert "No provider is set up" in empty["description"]
        port.act(session, action(view, "Open AI Settings"))
        assert calls(port, "settings") == [{"section": "ai"}]
        port.act(session, action(view, "Generate Names"))
        view = until(port, session)
        assert "no usable names" in items(view, "List.EmptyView")[0]["description"]
        port.act(session, action(view, "Generate Names"))
        view = until(port, session)
        assert titles(view) == ["activeUsers"]
        # Another style needs no new request, and is remembered for this command.
        picker = view["root"]["props"]["searchBarAccessory"]["props"]
        view = port.act(session, picker["actionId"], value="kebab-case")
        assert titles(view) == ["active-users"] and len(calls(port, "ai")) == 3
        assert buttons(view, items(view)[0]) == ["Paste Name", "Generate Names", "Copy Name"]
        port.act(session, action(view, "Paste Name"))
        port.act(session, action(view, "Copy Name"))
        assert calls(port, "paste") == calls(port, "copy") == [{"text": "active-users"}]
        # A changed description waits for Enter.
        view = port.search(session, "who was online")
        assert buttons(view, items(view)[0])[0] == "Generate Names"
        for command, style in [("name-file", "kebab-case"), ("name-class", "camelCase")]:
            _, view = port.open(command)
            assert view["root"]["props"]["searchBarAccessory"]["props"]["value"] == style


# ---- Fix Language

def test_layout_of_selection_and_clipboard(data):
    with port_of("fix-language", data, select="l;ylfu", paste=True, read="สวัสดี", copy=True) as port:
        _, reply = port.open("switch-selected-language")
        assert reply["message"] == "Layout switched" and calls(port, "paste") == [{"text": "สวัสดี"}]
        port.open("switch-clipboard-language", preferences={"firstLang": "en", "secondLang": "th"})
        assert calls(port, "copy") == [{"text": "l;ylfu"}]
        for command in ["switch-selected-language", "switch-clipboard-language"]:
            port.open(command, preferences={"firstLang": "th", "secondLang": "Thai"}, error="two different languages")
    with port_of("fix-language", data, select=NOTHING, read="") as port:
        port.open("switch-selected-language", error="No text is selected")
        port.open("switch-clipboard-language", error="no text on the clipboard")


def test_layout_form_follows_the_typing(data):
    with port_of("fix-language", data, paste=True, copy=True, settings=True) as port:
        session, view = port.open("fix-language")
        assert [n["props"]["id"] for n in view["root"]["children"]] == ["input"]
        typed = field(view, "input")["actionId"]
        for text, result in [("l;y", "สวั"), ("l;ylfu 👋", "สวัสดี 👋")]:
            view = port.act(session, typed, value=text)
            assert field(view, "result")["value"] == result
            # The app keeps what is typed as long as the field stays the same and has no value from here.
            assert field(view, "input")["actionId"] == typed and "value" not in field(view, "input")
        port.act(session, action(view, "Paste to Active App"), input="l;ylfu", result="x")
        port.act(session, action(view, "Copy Result"), input="l;ylfu", result="x")
        assert calls(port, "paste") == calls(port, "copy") == [{"text": "สวัสดี"}]
        view = port.act(session, typed, value="")
        assert "Copy Result" not in buttons(view)
        port.act(session, action(view, "Paste to Active App"), error="Type or paste", input=" ")
        _, view = port.open("fix-language", preferences={"firstLang": "en", "secondLang": "en"})
        assert "two different languages" in markdown(view) and buttons(view)[0] == "Open Settings"


# ---- Mem0

MEM0 = {"mem0ApiKey": KEY}


def test_mem0_adds_once_and_waits_for_the_memories(data):
    looks = []

    def routes(method, url, query, headers, body):
        assert headers["authorization"] == f"Token {KEY}"
        if url == "api.mem0.ai/v3/memories/add/":
            adds.append(body)
            return DOWN if len(adds) == 1 else (200, {"event_id": "ev-1", "status": "PENDING"})
        assert (method, url) == ("GET", "api.mem0.ai/v1/event/ev-1/")
        looks.append(url)
        # A look that fails must not send the text again.
        return [(200, {"status": "PENDING"}), DOWN, (200, {"status": "SUCCEEDED", "results": [
            {"event": "ADD", "data": {"memory": "Любит чай"}}, {"event": "UPDATE", "memory": "Runs daily"}]})][min(len(looks), 3) - 1]
    adds = []
    with web(routes) as (origin, _), port_of("mem0", data, origin, read="Я люблю чай 👋", copy=True) as port:
        session, view = port.open("add-memories", preferences=MEM0)
        assert titles(view) == ["Я люблю чай 👋"] and buttons(view, items(view)[0])[0] == "Add to Mem0"
        port.act(session, action(view, "Add to Mem0"))
        view = until(port, session)
        assert "could not be stored" in titles(view)[0]
        port.act(session, action(view, "Try Again"))
        view = until(port, session)
        assert [(i["title"], texts(i)) for i in items(view)[:2]] == [("Любит чай", ["ADD"]), ("Runs daily", ["UPDATE"])]
        assert "Add to Mem0" not in [a["title"] for a in view["actions"]]
        port.act(session, action(view, "Copy Memory", items(view)[0]))
        assert calls(port, "copy") == [{"text": "Любит чай"}]
        private(port, view)
    assert adds == [{"messages": [{"role": "user", "content": "Я люблю чай 👋"}], "user_id": "raycast"}] * 2


def test_mem0_edits_the_text_and_handles_an_empty_clipboard(data):
    routes, seen = replies((200, {"event_id": "e", "status": "PENDING"}), (200, {"status": "FAILED", "error": "Too vague"}),
                           (200, {"results": []}))
    with web(routes) as (origin, _), port_of("mem0", data, origin, read="") as port:
        session, view = port.open("add-memories", preferences=MEM0 | {"defaultUserId": "me"})
        assert "no text on the clipboard" in items(view, "List.EmptyView")[0]["title"]
        form = port.act(session, action(view, "Write Text"))
        assert port.refresh(session)["mode"] == "unchanged"
        port.act(session, action(form, "Save to Mem0"), error="Type the text", text="")
        port.act(session, action(form, "Save to Mem0"), text="Hm")
        view = until(port, session)
        panel = items(view, "List.Item.Detail")[0]["markdown"]
        assert "Too vague" in panel
        form = port.act(session, action(view, "Edit Text"))
        assert field(form, "text")["defaultValue"] == "Hm"
        port.act(session, action(form, "Save to Mem0"), text="Hm!")
        view = until(port, session)
        assert titles(view) == ["Nothing new to remember", "Hm!"]
    assert seen[0]["body"]["user_id"] == "me"


def test_mem0_lists_pages_and_recovers(data):
    def memory(i):
        return {"id": f"m-{i}", "memory": f"Memory {i} про чай", "agent_id": None, "created_at": "2026-01-02T03:04:05Z", "categories": ["food"]}
    pages = {"1": {"count": 52, "next": "https://api.mem0.ai/x", "results": [memory(i) for i in range(50)]},
             "2": {"count": 52, "next": None, "results": [memory(i) for i in range(49, 52)]}}
    broken = [DOWN, (401, {"detail": "Invalid"}), (200, "<html>"), (200, {"results": [], "count": 0, "next": None})]

    def routes(method, url, query, headers, body):
        assert (method, url, body) == ("POST", "api.mem0.ai/v3/memories/", {"filters": {"user_id": "raycast"}})
        return broken.pop(0) if broken else (200, pages[query["page"][0]])
    with web(routes) as (origin, _), port_of("mem0", data, origin, copy=True) as port:
        session, view = port.open("get-memories", preferences=MEM0)
        for words in ["HTTP 500", "rejected the API key", "invalid JSON", "Add some with"]:
            assert words in items(view, "List.EmptyView")[0]["description"], view
            view = port.act(session, action(view, "Refresh"))
        assert len(items(view)) == 50 and view["root"]["props"]["pagination"]["hasMore"] is True
        assert "52 total" in view["root"]["props"]["navigationTitle"]
        view = port.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        assert len(items(view)) == 52 and view["root"]["props"]["pagination"]["hasMore"] is False
        last = items(view)[-1]
        assert last["title"] == "Memory 51 про чай" and labels(view["root"])["Categories"] == "food"
        port.act(session, action(view, "Copy Memory", last))
        assert calls(port, "copy") == [{"text": "Memory 51 про чай"}]
        private(port, view)


def test_mem0_searches(data):
    routes, seen = replies(DOWN, (200, {"results": [{"memory": "Runs *daily*"}, {"memory": "Чай"}]}), (200, {"results": []}))
    with web(routes) as (origin, _), port_of("mem0", data, origin, copy=True) as port:
        session, view = port.open("search-memories", preferences=MEM0)
        port.act(session, action(view, "Search Memories"), query=" sport ")
        view = until(port, session)
        assert "HTTP 500" in markdown(view)
        port.act(session, action(view, "Try Again"))
        view = until(port, session)
        assert markdown(view).split() == ["Runs", "\\*daily\\*", "Чай"]
        assert labels(view["root"]) == {"Search": "sport", "Found": "2"}
        port.act(session, action(view, "Copy Results"))
        assert calls(port, "copy") == [{"text": "Runs *daily*\n\nЧай"}]
        form = port.act(session, action(view, "New Search"))
        port.act(session, action(form, "Search Memories"), query="x")
        assert "No memory matches" in markdown(until(port, session))
    assert seen[0]["url"] == "api.mem0.ai/v3/memories/search/"
    assert seen[0]["body"] == {"query": "sport", "filters": {"user_id": "raycast"}}


# ---- OpenRouter Quick Actions

ROUTER = {"apikey": KEY}


def chunk(text=None, finish=None, **more):
    delta = {} if text is None else {"content": text}
    return {"id": "gen-1", "provider": "Google", "choices": [{"delta": delta, "finish_reason": finish}], **more}


@contextmanager
def router(answer, generation=(404, {})):
    """`answer(number)` returns (status, json) or a list of events, sent as a stream: dicts and texts
    are sent, an Event is waited for. Without an end the stream is cut."""
    seen = []

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            assert self.path == "/openrouter.ai/api/v1/generation?id=gen-1" and self.headers["authorization"] == f"Bearer {KEY}"
            self.reply(*generation)

        def do_POST(self):
            assert self.path == "/openrouter.ai/api/v1/chat/completions" and self.headers["authorization"] == f"Bearer {KEY}"
            seen.append(json.loads(self.rfile.read(int(self.headers["Content-Length"]))))
            events = answer(len(seen))
            if isinstance(events, tuple):
                return self.reply(*events)
            self.close_connection = True
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream; charset=utf-8")
            self.end_headers()
            try:
                self.wfile.write(b": OPENROUTER PROCESSING\n\n")
                for event in events:
                    if isinstance(event, Event):
                        event.wait(20)
                        continue
                    text = event if isinstance(event, str) else json.dumps(event, ensure_ascii=False)
                    self.wfile.write(f"data: {text}\n\n".encode())
                    self.wfile.flush()
            except OSError:  # the extension stopped listening
                pass

        def reply(self, status, body):
            body = json.dumps(body).encode()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *_):
            pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    server.daemon_threads = True
    server.handle_error = lambda *_: None
    Thread(target=server.serve_forever, daemon=True).start()
    try:
        yield f"http://127.0.0.1:{server.server_port}", seen
    finally:
        server.shutdown()
        server.server_close()


def test_openrouter_streams_with_its_costs(data):
    go = Event()
    facts = {"data": {"total_cost": 0.00012, "latency": 321, "generation_time": 1500, "provider_name": "Vertex"}}

    def answer(_):
        return [chunk("Кратко"), go, chunk(": чай"), chunk(finish="stop"), {"id": "gen-1", "choices": [], "usage": {"cost": 0.00011}}, "[DONE]"]
    with router(answer, (200, facts)) as (origin, seen), port_of("openrouter-quick-actions", data, origin, select="Длинный текст", copy=True, paste=True) as port:
        session, view = port.open("summarize", preferences=ROUTER)
        view = until(port, session, lambda v: "Кратко" in markdown(v))
        assert buttons(view) == ["Stop"] and view["root"]["props"]["isLoading"]
        go.set()
        view = until(port, session, lambda v: labels(v["root"]).get("Provider") == "Vertex")
        assert markdown(view) == "Кратко: чай"
        assert labels(view["root"]) == {"Model": "google/gemini-3.5-flash-lite", "Request Cost": "$0.00012", "Provider": "Vertex",
                                        "Latency": "321 ms", "Duration": "1.50 s"}
        port.act(session, action(view, "Copy Results"))
        port.act(session, action(view, "Paste Results"))
        assert calls(port, "copy") == calls(port, "paste") == [{"text": "Кратко: чай"}]
        port.act(session, action(view, "Try Again"))
        view = until(port, session, lambda v: "Total Cost" in labels(v["root"]) and labels(v["root"]).get("Provider") == "Vertex")
        assert labels(view["root"])["Total Cost"] == "$0.00024" and len(calls(port, "select")) == 1
        private(port, view)
    assert seen[0]["messages"] == [{"role": "system", "content": "Summarize the following text as concise as possible:"},
                                   {"role": "user", "content": "Длинный текст"}]
    assert seen[0]["stream"] is True and "provider" not in seen[0]


def test_openrouter_commands_use_their_own_settings(data):
    own = ROUTER | {"provider_sort": "price", "model_proofread": "a/b", "provider_sort_proofread": "latency", "prompt_custom": "Rhyme"}
    done = [chunk("ok"), chunk(finish="stop"), "[DONE]"]
    with router(lambda _: done) as (origin, seen), port_of("openrouter-quick-actions", data, origin, select="t") as port:
        for command in ["proofread", "custom"]:
            session, _ = port.open(command, preferences=own)
            assert markdown(until(port, session)) == "ok"
    assert [(s["model"], s["provider"]) for s in seen] == [("a/b", {"sort": "latency"}), ("google/gemini-3.5-flash-lite", {"sort": "price"})]
    assert [s["messages"][0]["content"][:5] for s in seen] == ["Fix t", "Rhyme"]


def test_openrouter_failures_stop_and_the_clipboard(data):
    hold = Event()
    answers = [(401, {"error": {"message": "x"}}), (404, {"error": {"message": "No endpoints found for a/b."}}),
               [chunk("Half"), {"error": {"code": 502, "message": "Provider broke"}}], [chunk("Half")], [chunk("Part"), hold],
               [chunk("Whole"), chunk(finish="stop"), "[DONE]"]]
    with router(lambda n: answers[n - 1]) as (origin, seen), port_of("openrouter-quick-actions", data, origin, select=NOTHING, read="текст", settings=True) as port:
        session, view = port.open("custom", preferences=ROUTER)
        assert "no text to work with" in markdown(view) and buttons(view) == ["Try Again", "Use Clipboard Text"]
        port.act(session, action(view, "Use Clipboard Text"))
        for words, first in [("rejected the API key", "Open Settings"), ("Check the model ID", "Open Settings"),
                             ("Half\n\n---\n\nOpenRouter says: Provider broke", "Try Again"), ("ended before", "Try Again")]:
            view = until(port, session)
            assert words in markdown(view).replace("\\", "") and buttons(view)[0] == first, view
            port.act(session, action(view, "Try Again"))
        view = until(port, session, lambda v: "Part" in markdown(v))
        view = port.act(session, action(view, "Stop"))
        assert "You stopped" in markdown(view) and finished(view)
        port.act(session, action(view, "Try Again"))
        assert markdown(until(port, session)) == "Whole"
        hold.set()
        private(port, view)
    assert {s["messages"][-1]["content"] for s in seen} == {"текст"}


def test_openrouter_replaces_the_selection(data):
    answers = [chat("Fixed"), chat("Ответ 👋"), DOWN, chat("Ha", finish="length"), chat(" ")]
    with router(lambda n: answers[n - 1]) as (origin, seen), port_of("openrouter-quick-actions", data, origin, select=" Fixd\n", paste=True) as port:
        _, reply = port.open("proofread-no-ui", preferences=ROUTER | {"model_proofread_no_ui": "c/d"})
        assert "replaced" in reply["message"]
        port.open("execute", preferences=ROUTER)
        assert [c["text"] for c in calls(port, "paste")] == [" Fixed\n", " Ответ 👋\n"]
        for words in ["HTTP 500", "Nothing was changed", "Nothing was changed"]:
            port.open("execute", preferences=ROUTER, error=words)
        assert len(calls(port, "paste")) == 2
    assert [len(s["messages"]) for s in seen[:2]] == [2, 1]
    assert (seen[0]["model"], seen[1]["model"]) == ("c/d", "google/gemini-3.5-flash-lite")
    with port_of("openrouter-quick-actions", data, select=NOTHING) as port:
        port.open("execute", preferences=ROUTER, error="No text is selected")


# ---- Tokenizer

def ranks(count, *words):
    """A complete list: every byte, the given tokens, and tokens no text here contains."""
    tokens = [bytes([i]) for i in range(256)] + [w.encode() for w in words]
    tokens += [b"\0\1" + i.to_bytes(3, "big") for i in range(count - len(tokens))]
    return b"".join(base64.b64encode(t) + b" %d\n" % i for i, t in enumerate(tokens))


def test_tokenizer_downloads_once_and_counts(data):
    files = {"o200k_base": ranks(199_998, "he", "ll", "hell", "hello", " w", "or", " wor"), "p50k_base": ranks(50_280, "ab")}
    bad = [DOWN, (200, files["p50k_base"][:-400])]

    def routes(method, url, query, headers, body):
        asked.append(url)
        if bad:
            return bad.pop(0)
        return 200, files[url.rpartition("/")[2].removesuffix(".tiktoken")]
    asked = []
    with web(routes) as (origin, _), port_of("tokenizer", data, origin, select="hello world", read="ab ab👋") as port:
        port.open("tokenizeSelected", error="HTTP 500")
        port.open("tokenizeSelected", error="damaged")
        for _ in range(2):
            _, reply = port.open("tokenizeSelected")
            # "hello", then " wor", "l", "d"
            assert reply["message"] == "4 tokens (GPT-4o | o200k_base)"
        _, reply = port.open("tokenizeClipboard", preferences={"tokenizer": "p50k_base"})
        # "ab", " ", "ab", and the four bytes of the emoji
        assert reply["message"] == "7 tokens (GPT-3 | p50k_base)"
    base = "openaipublic.blob.core.windows.net/encodings/"
    assert asked == [base + "o200k_base.tiktoken"] * 3 + [base + "p50k_base.tiktoken"]
    # The next start needs no network, and repairs a damaged file.
    with port_of("tokenizer", data, select="hello", read="") as port:
        _, reply = port.open("tokenizeSelected")
        assert reply["message"] == "1 token (GPT-4o | o200k_base)"
        port.open("tokenizeClipboard", error="no text on the clipboard")
        (data / "o200k_base.tiktoken").write_bytes(b"junk")
        port.open("tokenizeSelected", error="Could not reach")
    with port_of("tokenizer", data, select=NOTHING) as port:
        port.open("tokenizeSelected", error="No text is selected")


# ---- Cursor Costs

SESSION = "user_1::SECRET.token-1"
CURSOR = {"workosSessionToken": "WorkosCursorSessionToken=user_1%3A%3ASECRET.token-1"}
SUMMARY = {
    "membershipType": "pro", "billingCycleStart": "2025-11-21T12:00:00.000Z", "billingCycleEnd": "2025-12-21T12:00:00.000Z",
    "individualUsage": {"plan": {"enabled": True, "used": 1107, "limit": 2000, "remaining": 893,
                                 "breakdown": {"included": 2000, "bonus": 100, "total": 2100}, "autoPercentUsed": 12.5}}}
SPENT = {"aggregations": [{"modelIntent": "small", "totalCents": 500, "inputTokens": "1500"},
                          {"modelIntent": "big-model", "totalCents": 2000, "outputTokens": "2000000", "cacheReadTokens": "1"}],
         "totalCostCents": 2500, "totalInputTokens": "1500", "totalOutputTokens": "2000000", "totalCacheReadTokens": "1"}
LOGIN = (200, "\n<!DOCTYPE html><title>Sign in</title>")


def cursor(summary=lambda: (200, SUMMARY), usage=lambda: (200, SPENT)):
    asked = []

    def routes(method, url, query, headers, body):
        assert (headers["cookie"], headers["origin"]) == (f"WorkosCursorSessionToken={SESSION}", "https://cursor.com")
        if (method, url) == ("GET", "cursor.com/api/usage-summary"):
            return summary()
        assert (method, url) == ("POST", "cursor.com/api/dashboard/get-aggregated-usage-events")
        asked.append(body)
        return usage()
    return routes, asked


def test_cursor_list_shows_costs_and_opens_pages(data):
    routes, asked = cursor()
    with web(routes) as (origin, _), port_of("cursor-costs", data, origin, copy=True, open=True) as port:
        session, view = port.open("cursor-costs-list", preferences=CURSOR)
        assert titles(view) == ["Billing Period", "Usage Limit", "Total Cost", "Bonus", "Free Usage", "big-model", "small"]
        assert titles(view, "List.Section") == ["Subscription", "Cost Summary", "Models (2)"]
        limit, model = row(view, "Usage Limit"), row(view, "big-model")
        assert (limit["subtitle"], texts(limit)) == ("$12.07 / $20.00", ["60%", "$8.93 left"])
        assert (model["subtitle"], texts(model)) == ("$20.00", ["80.0%", "2.0m"])
        assert texts(row(view, "Billing Period")) == ["Nov 21 - Dec 21, 2025"] and row(view, "Free Usage")["subtitle"] == "$4.00"
        assert not view["root"]["props"]["isShowingDetail"]
        view = port.act(session, action(view, "Show Details", model))
        assert view["root"]["props"]["isShowingDetail"] and labels(view["root"])["Total Tokens"] == "1,500"
        port.act(session, action(view, "Copy Model Name", row(view, "big-model")))
        port.act(session, action(view, "Copy Cost", row(view, "big-model")))
        port.act(session, action(view, "Open Billing", row(view, "Usage Limit")))
        port.act(session, action(view, "Open Usage Dashboard", row(view, "small")))
        assert [c["text"] for c in calls(port, "copy")] == ["big-model", "$20.00"]
        assert [c["target"] for c in calls(port, "open")] == [f"https://cursor.com/dashboard?tab={t}" for t in ("billing", "usage")]
        assert len(asked) == 1 and port.refresh(session)["mode"] == "unchanged"
        port.act(session, action(view, "Refresh"))
        assert len(asked) == 2
        private(port, view, secret="SECRET")
    assert asked[0]["teamId"] == -1 and asked[0]["startDate"] == 1763726400000 and asked[0]["endDate"] > 1763726400000


def test_cursor_list_failures_and_recovery(data):
    answers = [LOGIN, (401, {}), (307, ""), DOWN, (200, [1])]
    routes, asked = cursor(usage=lambda: answers.pop(0) if answers else (200, SPENT))
    with web(routes) as (origin, _), port_of("cursor-costs", data, origin) as port:
        session, view = port.open("cursor-costs-list", preferences=CURSOR)
        for words, first in [("did not accept", "Open Settings")] * 3 + [("HTTP 500", "Refresh"), ("could not read", "Refresh")]:
            assert words in markdown(view).replace("\\", "") and buttons(view)[0] == first, view
            private(port, view, secret="SECRET")
            view = port.act(session, action(view, "Refresh"))
        assert "big-model" in titles(view)


def test_cursor_without_a_billing_period_shows_the_month(data):
    down = [True]
    routes, asked = cursor(summary=lambda: DOWN if down else (200, SUMMARY), usage=lambda: (200, {}))
    with web(routes) as (origin, _), port_of("cursor-costs", data, origin) as port:
        session, view = port.open("cursor-costs-list", preferences=CURSOR)
        assert "costs of this month" in notice(view) and titles(view) == ["Total Cost"]
        assert "costs of this month" not in notice(port.act(session, action(view, "Show Details")))
        down.clear()
        _, view = port.open("cursor-costs-list", preferences=CURSOR | {"dateRangeSource": "month"})
        assert notice(view) == "" and "Cost Summary, This Month" in titles(view, "List.Section")
    first = time.localtime(asked[1]["startDate"] / 1000)
    assert (first.tm_mday, first.tm_hour, first.tm_min) == (1, 0, 0) and first.tm_mon == time.localtime().tm_mon


def tray_effects(menus):
    def shown(params):
        menus.append(params)
        return True
    return {"host.tray.set": shown, "host.tray.remove": True,
            "host.background.retain": lambda p: {"retained": True, "key": p["key"]}, "host.background.release": {"retained": False}}


def lines(menu):
    return [i["title"] for i in menu["items"]]


def item_id(menu, title):
    return next(i["id"] for i in menu["items"] if i["title"] == title)


def test_cursor_tray_shows_acts_and_goes(data):
    answers, menus = [(200, SPENT), LOGIN], []
    routes, asked = cursor(usage=lambda: answers.pop(0) if answers else (200, SPENT))
    options = {"menuBarDisplay": "both", "menuBarIcon": "progress", "showRefreshButton": True, "showSettingsButton": True}
    with web(routes) as (origin, _), port_of("cursor-costs", data, origin, open=True, settings=True, **tray_effects(menus)) as port:
        _, reply = port.open("cursor-costs-menu", preferences=CURSOR | options)
        assert reply["mode"] == "unchanged"
        menu = menus[0]
        assert (menu["title"], menu["icon"]) == ("$12.07 • 60%", "resources/progress-50.png")
        assert (port.package / menu["icon"]).is_file()
        assert lines(menu)[:5] == ["Cursor: $25.00 • 60% used", "Subscription", "Period: Nov 21 - Dec 21, 2025", "Plan: Pro",
                                   "Usage: $12.07 / $20.00 (60%) • $8.93 left"]
        assert "big-model • 80.0% • 2.0m • $20.00" in lines(menu)
        assert calls(port, "host.background.retain")[0]["durable"] is True
        def click(title, of):
            port.request("background.event", resourceId=menu["resourceId"], actionId=item_id(of, title))
        click("Open Dashboard", menu)
        click("Settings", menu)
        assert calls(port, "open") == [{"target": "https://cursor.com/dashboard?tab=usage"}] and len(calls(port, "settings")) == 1
        # A session that ended is shown in the menu, which stays usable.
        click("Refresh", menu)
        assert menus[1]["title"] == "⚠" and "session token does not work" in lines(menus[1])[0]
        click("Try Again", menus[1])
        assert menus[2]["title"] == "$12.07 • 60%"
        private(port, *menus, secret="SECRET")
        click("Remove from Tray", menus[2])
        assert calls(port, "host.tray.remove") and calls(port, "host.background.release")
        assert not (data / "tray.protected").exists() or sys.platform == "darwin"


def test_cursor_tray_comes_back_after_a_restart(data):
    menus = []
    routes, _ = cursor()
    with web(routes) as (origin, _):
        with port_of("cursor-costs", data, origin, **tray_effects(menus)) as port:
            port.open("cursor-costs-menu", preferences=CURSOR)
        with port_of("cursor-costs", data, origin, **tray_effects(menus)) as port:
            port.request("background.activate", key="cursor-costs-menu")
            end = time.monotonic() + 15
            while len(menus) < 2 and time.monotonic() < end:
                # Any request lets the harness answer the calls of the background task.
                port.request("background.event", resourceId="cursor-costs-menu", actionId="line-1")
                time.sleep(0.05)
            assert len(menus) == 2 and menus[1]["title"] == menus[0]["title"] == "60%"


if __name__ == "__main__":
    run(globals())
