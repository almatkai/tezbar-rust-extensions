"""Protocol tests for the coding-agents lane. Run through tools/verify.py."""
from datetime import datetime, timedelta, timezone
from pathlib import Path
import json
import os
import struct
import sys
from threading import Event
import time

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, run, titles, web  # noqa: E402

BINS = sys.argv[1]
SECRET = "SECRET-key-1234567890"
JSON = {"Content-Type": "application/json"}
LONG = "Очень длинный текст 👋 " * 400


def port(slug, data, effects=None, origin=None, home=None, **env):
    """An extension that sees an empty home folder instead of the real one."""
    home = Path(home or data / "home")
    home.mkdir(parents=True, exist_ok=True)
    env = {"USERPROFILE": str(home), "HOME": str(home), "LOCALAPPDATA": str(home),
           "OPENCODEX_HOME": str(home / "opencodex"), "OPENCODEX_ADMIN_AUTH_TOKEN": "", **env}
    base = {"host.clipboard.write": {"written": True}, "host.clipboard.writeText": {"written": True},
            "host.shell.open": {"opened": True}, "host.settings.open": {"opened": True}}
    return Port(BINS, LANE, slug, data / "data", {**base, **(effects or {})}, origin, env)


def text(reply):
    return json.dumps(reply, ensure_ascii=False)


def copied(p):
    return next(text(params) for method, params in reversed(p.calls) if method.startswith("host.clipboard.write"))


def opened(p):
    return next(params["target"] for method, params in reversed(p.calls) if method == "host.shell.open")


def picker(view):
    return view["root"]["props"]["searchBarAccessory"]["props"]


def no_secret(data, *replies, secret=SECRET):
    for file in Path(data).rglob("*"):
        if file.is_file() and "home" not in file.parts:
            assert secret.encode() not in file.read_bytes(), f"secret in {file}"
    for reply in replies:
        assert secret not in text(reply), "secret in a view"


def wait(p, session):
    """Refreshes until the answer is complete."""
    for _ in range(200):
        view = p.refresh(session)
        if not view["root"]["props"].get("isLoading"):
            return view
        time.sleep(0.05)
    raise AssertionError("The answer never ended")


def events(*parts, end="stop"):
    lines = [json.dumps({"choices": [{"delta": {"content": part}}]}, ensure_ascii=False) for part in parts]
    if end:
        lines.append(json.dumps({"choices": [{"delta": {}, "finish_reason": end}]}))
    return "".join(f"data: {line}\n\n" for line in lines) + ("data: [DONE]\n\n" if end else "")


SSE = {"Content-Type": "text/event-stream"}


# OpenCode

def test_opencode(data):
    mood = {"status": 500}
    paid = {"cost": {"input": 1, "output": 2}}
    config = {"config": {"provider": {"zen": {
        "api": "https://opencode.ai/inference/openai/v1", "models": {"a": {"name": "Модель 👋", **paid}, "b": paid}}}}}

    def routes(method, host, path, query, headers, body):
        assert (method, host, path) == ("GET", "opencode.ai", "/console/api/config")
        assert headers.get("Authorization", headers.get("authorization")) == f"Bearer {SECRET}"
        return mood["status"], config if mood["status"] == 200 else {"error": SECRET}, JSON

    with web(routes) as (origin, seen), port("opencode", data, origin=origin) as p:
        p.open("refresh-models", error="key in the extension settings first")
        assert not seen
        key = {"apiKey": SECRET}
        p.open("refresh-models", preferences=key, error="500")
        mood["status"] = 401
        p.open("refresh-models", preferences=key, error="rejected the API key")
        mood["status"] = 200
        _, reply = p.open("refresh-models", preferences=key)
        assert "offers 2 Zen models" in text(reply), reply
    no_secret(data, reply)


# OpenCodex Usage

def opencodex(mood):
    soon = int(time.time() + 3600)
    reports = [
        {"provider": "openai", "label": "ChatGPT (login)", "quota": {"weeklyPercent": 40, "weeklyResetAt": soon}},
        {"provider": "anthropic", "quota": {"fiveHourPercent": 95, "fiveHourResetAt": soon * 1000, "weeklyPercent": 20}},
        {"provider": "mine", "label": "Свой 👋", "quota": {}, "error": "no login"},
    ]
    entry = {"provider": "openai", "requests": 1234, "measuredRequests": 1200, "totalTokens": 2_500_000,
             "shareRatio": 0.5, "estimatedCostUsd": 1.5}
    usage = {"summary": {**entry, "coverageRatio": 0.97, "inputTokens": 5}, "providers": [entry],
             "models": [{**entry, "model": "gpt-x", "resolvedModel": "gpt-x-2"}],
             "days": [{"date": datetime.now().strftime("%Y-%m-%d"), "requests": 7, "totalTokens": 10,
                       "models": [{"model": "gpt-x", "requests": 7, "totalTokens": 10}]}]}

    def routes(method, host, path, query, headers, body):
        if mood.get("down"):
            return 503, "busy"
        if {k.lower(): v for k, v in headers.items()}.get("x-opencodex-api-key") != mood["token"]:
            return 401, {"error": "no"}, JSON
        if mood.get("page"):
            return 200, "<html>", {"Content-Type": "text/html"}
        if path == "/api/provider-quotas":
            return 200, {"reports": [] if mood.get("empty") else reports}, JSON
        if path == "/api/providers":
            return 200, [{"name": "openai", "adapter": "chatgpt", "baseUrl": "https://chatgpt.com"}], JSON
        if path == "/api/config":
            return 200, {"defaultProvider": "openai"}, JSON
        mood["query"] = query
        return 200, usage, JSON

    return routes


def test_opencodex_provider_usage(data):
    mood = {"token": SECRET, "down": True}
    folder = data / "home" / "opencodex"
    folder.mkdir(parents=True)
    with web(opencodex(mood)) as (origin, seen), port("opencodex-usage", data, origin=origin) as p:
        session, view = p.open("provider-usage")
        assert items(view, "List.EmptyView")[0]["title"] == "OpenCodex cannot be reached", view
        mood["down"] = False
        view = p.act(session, action(view, "Refresh"))
        assert "admin-api-token" in text(view) and titles(view, "List.EmptyView") == ["OpenCodex needs an admin token"]
        # The token of a proxy on this computer is found by itself, and only for this computer.
        (folder / "admin-api-token").write_text(SECRET + "\n", encoding="utf-8")
        view = p.act(session, action(view, "Refresh"))
        assert titles(view) == ["Claude", "Codex", "Свой 👋"], titles(view)
        assert "Default" in text(view) and "1,234" in text(view) and "resets in" in text(view)
        p.act(session, action(view, "Copy Quota Summary", items(view)[1]))
        assert "Codex: Weekly: 40%" in copied(p)
        p.act(session, action(view, "Open OpenCodex Dashboard"))
        assert opened(p).startswith("http://127.0.0.1:10100")
        p.act(session, action(view, "Open Settings"))
        mood["page"] = True
        view = p.act(session, action(view, "Refresh"))
        assert "not like an opencodex proxy" in text(view)
        mood.update(page=False, empty=True)
        view = p.act(session, action(view, "Refresh"))
        assert titles(view, "List.EmptyView") == ["No providers are connected"]
        sent = len(seen)
        _, view = p.open("provider-usage", preferences={"baseUrl": "https://proxy.example.com"})
        assert "token of that server" in text(view)
        assert all(SECRET not in text(call[4]) for call in seen[sent:]), "local token sent to another computer"
    no_secret(data, view)


def test_opencodex_stats(data):
    mood = {"token": SECRET, "down": True}
    with web(opencodex(mood)) as (origin, _), port("opencodex-usage", data, origin=origin) as p:
        session, view = p.open("usage-stats", preferences={"adminToken": SECRET})
        assert titles(view, "List.EmptyView") == ["OpenCodex cannot be reached"]
        mood["down"] = False
        view = p.act(session, action(view, "Refresh"))
        assert mood["query"] == "range=30d&surface=all"
        assert titles(view)[:3] == ["Everything", "Codex", "gpt-x-2"] and len(titles(view)) == 4, titles(view)
        assert "$1.50" in text(view) and "2.5M" in text(view)
        view = p.act(session, action(view, "Show Only Claude"))
        view = p.act(session, picker(view)["actionId"], value="7d")
        assert mood["query"] == "range=7d&surface=claude" and titles(view)[0] == "Claude"
        assert picker(view)["value"] == "7d"
        p.act(session, action(view, "Open Usage Dashboard"))
        assert opened(p).endswith("/#usage")
        no_secret(data, view)


TRAY = {"host.tray.set": {"ok": True}, "host.tray.remove": {"ok": True}, "host.background.release": {"released": True},
        "host.background.retain": lambda params: {"retained": True, "key": params["key"]}}


def menu(p):
    return next(params for method, params in reversed(p.calls) if method == "host.tray.set")


def entry(p, title):
    return next(item["id"] for item in menu(p)["items"] if item["title"].startswith(title))


def test_opencodex_menu(data):
    mood = {"token": SECRET}
    settings = {"adminToken": SECRET, "menuBarShowProvider": "provider", "menuBarWindow": "worst"}
    with web(opencodex(mood)) as (origin, _):
        with port("opencodex-usage", data, TRAY, origin) as p:
            _, reply = p.open("usage-menu-bar", preferences=settings)
            assert reply["mode"] != "view" and menu(p)["title"] == "Claude 95%", menu(p)
            lines = [item["title"] for item in menu(p)["items"]]
            assert "Codex" in lines and any(line.startswith("Weekly: 40%, resets in") for line in lines), lines
            assert {item.get("commandName") for item in menu(p)["items"]} >= {"provider-usage", "usage-stats"}
            retained = next(params for method, params in p.calls if method == "host.background.retain")
            assert SECRET not in text(retained) and SECRET not in text(menu(p))
            p.request("background.event", resourceId="usage-menu-bar", actionId=entry(p, "Open OpenCodex"))
            assert opened(p).startswith("http://127.0.0.1:10100")
            old = entry(p, "Refresh")
            mood["down"] = True
            p.request("background.event", resourceId="usage-menu-bar", actionId=old)
            assert menu(p)["title"] == "" and entry(p, "OpenCodex cannot be reached")
            p.request("background.event", resourceId="usage-menu-bar", actionId=old, error="no longer available")
            mood["down"] = False
            p.request("background.event", resourceId="usage-menu-bar", actionId=entry(p, "Refresh"))
            assert menu(p)["title"] == "Claude 95%"
            p.request("background.event", resourceId="usage-menu-bar", actionId=entry(p, "Extension Settings"))
        no_secret(data)
        # After a restart of the app.
        with port("opencodex-usage", data, TRAY, origin) as p:
            p.request("background.activate", key="usage-menu-bar", data={})
            assert menu(p)["title"] == "Claude 95%"
            p.request("background.event", resourceId="usage-menu-bar", actionId=entry(p, "Remove This Item"))
            assert {method for method, _ in p.calls} >= {"host.tray.remove", "host.background.release"}


# AI Usage Tracker

def test_usage_tracker(data):
    mood = {"status": 503}

    def routes(method, host, path, query, headers, body):
        assert host == "date.nager.at" and path.startswith("/api/v3/PublicHolidays/")
        year = path.split("/")[-2]
        return mood["status"], [{"date": f"{year}-01-01"}, {"date": "junk"}], JSON

    with web(routes) as (origin, seen), port("ai-usage-tracker", data, origin=origin) as p:
        session, view = p.open("track-ai-usage")
        assert view["root"]["type"] == "Form" and not seen
        view = p.act(session, action(view, "Save"), usagePct="lots", requestCost="0.3", country="DE")
        assert "whole number" in items(view, "Form.TextField")[0]["error"]
        view = p.act(session, action(view, "Save"), usagePct="100%", requestCost="0,5", country="DE")
        assert view["root"]["type"] == "Detail" and "Holidays are not counted" in text(view)
        mood["status"] = 200
        view = p.act(session, action(view, "Refresh"))
        assert "Holidays are not counted" not in text(view) and "Germany" in text(view)
        assert seen[-1][2].endswith("/DE")
        form = p.act(session, action(view, "Update Usage"))
        assert [f["defaultValue"] for f in items(form, "Form.TextField")] == ["100"]
        view = p.act(session, action(form, "Save"), usagePct="0")
        assert "Nothing used yet" in text(view)
        form = p.act(session, action(view, "Settings"))
        view = p.act(session, form["root"]["props"]["backActionId"])
        p.act(session, action(view, "Open Holiday Source"))
        assert opened(p) == "https://date.nager.at/"
        # A saved list stays in use while the service is away.
        mood["status"] = 503
        view = p.act(session, action(view, "Refresh"))
        assert "Holidays are not counted" not in text(view)
        _, view = p.open("track-ai-usage")
        assert view["root"]["type"] == "Detail"


# Command Code AI

MODELS = {"data": [{"id": "deepseek/deepseek-v4-flash", "name": "DeepSeek Flash", "supported_endpoints": ["/chat/completions"]},
                   {"id": "claude-x", "name": "Claude X", "supported_endpoints": ["/messages"]}]}


def test_commandcode_models(data):
    mood = {"status": 500}
    with web(lambda *_: (mood["status"], MODELS, JSON)) as (origin, seen), port("commandcode-ai", data, origin=origin) as p:
        p.open("refresh-models", error="500")
        mood["status"] = 200
        _, reply = p.open("refresh-models")
        assert "2 Command Code models" in text(reply)
        assert (seen[-1][1], seen[-1][2]) == ("api.commandcode.ai", "/provider/v1/models")


def test_commandcode_chat(data):
    mood = {"answer": (500, {"error": {"message": f"broken with {SECRET}"}}, JSON)}
    release = Event()

    def routes(method, host, path, query, headers, body):
        if path.endswith("/models"):
            return 200, MODELS, JSON
        mood["path"], mood["headers"], mood["body"] = path, {k.lower(): v for k, v in headers.items()}, json.loads(body)
        if mood["answer"] == "slow":
            release.wait(20)
            return 200, events("late"), SSE
        return mood["answer"]

    yes = {"host.dialog.confirm": {"response": 1}}
    with web(routes) as (origin, _), port("commandcode-ai", data, yes, origin) as p:
        session, view = p.open("ask-commandcode-ai")
        form = p.act(session, action(view, "New Conversation"))
        assert [c["value"] for c in items(form, "Form.Dropdown.Item")][-1] == "claude-x"
        field = items(form, "Form.TextArea")[0]["id"]
        p.act(session, action(form, "Send to Command Code"), error="Type a message first", **{field: "  "})
        view = p.act(session, action(form, "Send to Command Code"), **{field: "Привет?", "model": "claude-x"})
        assert "Add your Command Code key" in text(view), "asks for a key"
        # The key that the Command Code program saved is used.
        folder = data / "home" / ".commandcode"
        folder.mkdir()
        (folder / "auth.json").write_text(json.dumps({"apiKey": SECRET}), encoding="utf-8")
        session, view = p.open("ask-commandcode-ai")
        form = p.act(session, action(view, "New Conversation"))
        field = items(form, "Form.TextArea")[0]["id"]
        p.act(session, action(form, "Send to Command Code"), **{field: "Привет? 👋", "model": "claude-x"})
        view = wait(p, session)
        assert "broken with" in text(view) and titles(view) == ["Привет? 👋"], view
        no_secret(data, view)
        assert mood["path"] == "/provider/v1/messages" and mood["headers"]["x-api-key"] == SECRET
        claude = [{"type": "content_block_delta", "delta": {"type": "text_delta", "text": "Да, "}},
                  {"type": "content_block_delta", "delta": {"type": "text_delta", "text": "👋 ![x](https://t.example/i.png)"}},
                  {"type": "message_delta", "delta": {"stop_reason": "end_turn"}}, {"type": "message_stop"}]
        mood["answer"] = (200, "".join(f"event: x\ndata: {json.dumps(e, ensure_ascii=False)}\n\n" for e in claude), SSE)
        p.act(session, action(view, "Ask Again"))
        view = wait(p, session)
        assert "Да, 👋 !\\[x]" in items(view, "List.Item.Detail")[0]["markdown"] and len(titles(view)) == 1, view
        assert p.events, "the view was asked to refresh"
        # The search bar sends the next message, with the conversation before it.
        view = p.search(session, "Ещё")
        mood["answer"] = "slow"
        view = p.act(session, action(view, "Send to Command Code"))
        assert view["root"]["props"]["isLoading"]
        for _ in range(100):
            if len(mood["body"]["messages"]) == 3:
                break
            time.sleep(0.05)
        assert [m["role"] for m in mood["body"]["messages"]] == ["user", "assistant", "user"], mood["body"]
        view = p.act(session, action(view, "Stop"))
        assert "Stopped" in text(view) and not view["root"]["props"]["isLoading"]
        release.set()
        p.act(session, action(view, "Copy Answer", items(view)[-1]))
        assert "Да," in copied(p)
        p.act(session, action(view, "Copy Conversation"))
        assert "You:" in copied(p)
        view = p.act(session, action(view, "All Conversations"))
        assert titles(view) == ["Привет? 👋"]
        view = p.act(session, action(view, "Open Conversation"))
        assert len(titles(view)) == 2
        view = p.act(session, action(view, "Delete Conversation"))
        assert titles(view) == [] and titles(view, "List.EmptyView") == ["No conversations yet"]
        p.dispose(session)
    no_secret(data, view)


# Hermes Agent

def hermes(mood):
    def routes(method, host, path, query, headers, body):
        mood["host"] = host
        if path == "/v1/models":
            return (200, {"data": [{"id": "other"}, {"id": "hermes-agent"}]}, JSON) if mood.get("up") else (401, {}, JSON)
        if path == "/health":
            return 200, {"version": "1.2", "sessions": 3}, JSON
        if path == "/v1/chat/completions":
            mood["body"], mood["headers"] = json.loads(body), {k.lower(): v for k, v in headers.items()}
            return mood.get("answer") or (200, events("Ответ ", "готов"), SSE)
        return (200, "page") if mood["marker"].exists() else (503, "starting")
    return routes


def test_hermes_ask(data):
    mood = {"up": True, "answer": (502, "<html>")}
    with web(hermes(mood)) as (origin, seen), port("hermes-agent", data, origin=origin) as p:
        token = {"token": SECRET}
        session, form = p.open("ask", preferences=token)
        field = items(form, "Form.TextArea")[0]["id"]
        p.act(session, action(form, "Ask Hermes"), error="Type a question", **{field: ""})
        view = p.act(session, action(form, "Ask Hermes"), **{field: "Что *это*?"})
        view = wait(p, session)
        assert "HTTP 502" in text(view)
        mood["answer"] = None
        p.act(session, action(view, "Ask Again"))
        view = wait(p, session)
        assert "Ответ готов" in text(view) and mood["body"]["model"] == "hermes-agent"
        assert mood["headers"]["authorization"] == f"Bearer {SECRET}"
        p.act(session, action(view, "Copy Answer"))
        assert "Ответ готов" in copied(p)
        view = p.act(session, action(view, "New Question"))
        assert items(view, "Form.TextArea")[0]["id"] != field, "a new form starts empty"
        p.dispose(session)
        mood["answer"] = (200, events("half", end=None), SSE)
        session, view = p.open("ask", preferences={**token, "modelName": "own"}, arguments={"question": LONG})
        view = wait(p, session)
        assert "half" in text(view) and "ended before the answer was complete" in text(view)
        assert mood["body"]["model"] == "own"
        mood["answer"] = (200, {"choices": [{"message": {"content": "whole"}, "finish_reason": "stop"}]}, JSON)
        p.act(session, action(view, "Ask Again"))
        assert "whole" in text(wait(p, session))
        _, view = p.open("ask", preferences={"endpoint": "ftp://x"}, arguments={"question": "a"})
        assert view["root"]["type"] == "Detail"
    no_secret(data, view)


def test_hermes_text(data):
    mood = {"up": True}
    clip = {"text": ""}
    effects = {"host.clipboard.read": lambda _: clip, "host.selection.read": lambda _: clip["text"],
               "host.clipboard.pasteText": {"pasted": True}}
    with web(hermes(mood)) as (origin, _), port("hermes-agent", data, effects, origin) as p:
        session, view = p.open("clipboard")
        assert "no text" in text(view)
        clip["text"] = "Скопировано 👋"
        view = p.act(session, action(view, "Refresh"))
        assert "Скопировано" in items(view, "Form.Description")[0]["text"]
        p.act(session, action(view, "Ask Hermes"), **{items(view, "Form.TextArea")[0]["id"]: ""})
        view = wait(p, session)
        assert "Скопировано 👋" in mood["body"]["messages"][0]["content"] and "Ответ готов" in text(view)
        p.act(session, action(view, "Copy Everything"))
        assert "Clipboard:" in copied(p)
        clip["text"] = ""
        session, view = p.open("selected-text")
        assert "No text is selected" in text(view)
        clip["text"] = "bonjour ``` x"
        session, view = p.open("selected-text")
        assert len(titles(view)) == 10
        p.act(session, action(view, "Translate to English"))
        view = wait(p, session)
        assert "bonjour" in mood["body"]["messages"][0]["content"]
        p.act(session, action(view, "Paste Answer"))
        assert ("host.clipboard.pasteText", {"text": "Ответ готов"}) in p.calls
        view = p.act(session, action(view, "Choose Another Task"))
        assert len(titles(view)) == 10


def test_hermes_chat(data):
    mood = {"up": True}
    yes = {"host.dialog.confirm": {"response": 1}}
    with web(hermes(mood)) as (origin, _), port("hermes-agent", data, yes, origin) as p:
        session, view = p.open("chat")
        assert titles(view, "List.EmptyView") == ["Start a conversation"]
        view = p.search(session, "Первый")
        p.act(session, action(view, "Send to Hermes"))
        view = wait(p, session)
        assert titles(view) == ["Первый"]
        # Enter on a message that was sent opens the form instead of sending it twice.
        form = p.act(session, action(view, "Send to Hermes"))
        assert form["root"]["type"] == "Form"
        view = p.act(session, form["root"]["props"]["backActionId"])
        form = p.act(session, action(view, "Write a Longer Message"))
        p.act(session, action(form, "Send to Hermes"), **{items(form, "Form.TextArea")[0]["id"]: "Второй\nстрока"})
        view = wait(p, session)
        assert titles(view) == ["Второй строка", "Первый"] and len(mood["body"]["messages"]) == 3
        p.dispose(session)
        session, view = p.open("chat")
        assert titles(view) == ["Второй строка", "Первый"], "the last conversation is opened again"
        p.effects["host.dialog.confirm"] = {"response": 0}
        view = p.act(session, action(view, "All Conversations"))
        p.act(session, action(view, "Delete All Conversations"))
        p.effects.update(yes)
        view = p.act(session, action(view, "Delete All Conversations"))
        assert titles(view) == []


def test_hermes_status(data):
    mood = {"up": False}
    with web(hermes(mood)) as (origin, _), port("hermes-agent", data, origin=origin) as p:
        session, view = p.open("status", preferences={"token": SECRET})
        assert "rejected the API token" in text(view) and "Not connected" in text(view)
        mood["up"] = True
        view = p.act(session, action(view, "Refresh"))
        assert "Hermes is connected" in text(view) and "1.2" in text(view)
        p.act(session, action(view, "Copy Endpoint"))
        assert "127.0.0.1:8642" in copied(p)
        no_secret(data, view)
        _, view = p.open("status", preferences={"endpoint": "ftp://x"})
        assert "Check the API endpoint" in text(view)


def program(folder, name, windows, other):
    folder.mkdir(parents=True, exist_ok=True)
    file = folder / (name + (".cmd" if os.name == "nt" else ""))
    file.write_text(windows if os.name == "nt" else other, encoding="utf-8")
    file.chmod(0o755)
    return file


def test_hermes_webchat(data):
    marker = data / "started.txt"
    mood = {"marker": marker}
    empty = data / "nothing"
    empty.mkdir()
    with web(hermes(mood)) as (origin, _):
        with port("hermes-agent", data, origin=origin, PATH=str(empty)) as p:
            p.open("open-webchat", error="hermes program was not found")
            p.open("open-webchat", preferences={"endpoint": "https://far.example.com"}, error="does not run on far.example.com")
        folder = data / "bin with space"
        program(folder, "hermes", f'@echo off\necho %* > "{marker}"\n', f'#!/bin/sh\necho "$@" > "{marker}"\n')
        with port("hermes-agent", data, origin=origin, PATH=os.pathsep.join([str(folder), os.environ["PATH"]])) as p:
            _, reply = p.open("open-webchat")
            assert "opened" in text(reply) and opened(p).startswith("http://127.0.0.1:9119")
            assert marker.read_text(encoding="utf-8").split() == ["dashboard", "--no-open"]
            marker.write_text("old", encoding="utf-8")
            p.open("open-webchat")
            assert marker.read_text(encoding="utf-8") == "old", "a running dashboard is not started again"


# Grok Build Agents

def cursor(mood):
    now = datetime.now(timezone.utc)
    pr = "https://github.com/acme/app/pull/42"

    def agent(name, status, hours, **target):
        return {"id": f"bc_{name}", "name": f"Агент {name}", "status": status, "summary": "Did *it*",
                "createdAt": (now - timedelta(hours=hours)).isoformat(), "source": {"repository": "github.com/acme/app", "ref": "main"},
                "target": {"url": f"https://cursor.com/agents?id=bc_{name}", **target}}

    def routes(method, host, path, query, headers, body):
        assert host == "api.cursor.com"
        assert {k.lower(): v for k, v in headers.items()}["authorization"] == f"Bearer {SECRET}"
        if mood.get("status"):
            return mood["status"], {"error": f"no {SECRET}"}, JSON
        mood["last"] = (method, path, json.loads(body) if body else None)
        if path == "/v0/models":
            return 200, {"models": ["auto", "grok-x"]}, JSON
        if path.endswith("/conversation"):
            return 200, {"messages": [{"type": "user_message", "text": "Сделай"}, {"type": "assistant_message", "text": "Готово 👋"}]}, JSON
        if method == "GET" and "cursor=next" in query:
            return 200, {"agents": [agent("c", "ERROR", 24 * 60), agent("a", "RUNNING", 0)]}, JSON
        if method == "GET":
            return 200, {"agents": [agent("a", "RUNNING", 0), agent("b", mood.get("b", "FINISHED"), 0, prUrl=pr)], "nextCursor": "next"}, JSON
        return 200, {"id": "bc_new", "target": {"url": "https://cursor.com/agents?id=bc_new"}}, JSON

    return routes


KEY = {"apiKey": SECRET}


def test_cursor_list(data):
    mood = {"status": 500}
    asked = []
    effects = {"host.dialog.confirm": lambda params: asked.append(params) or {"response": mood.get("answer", 1)},
               "host.window.launchCommand": {"launched": True}}
    with web(cursor(mood)) as (origin, seen), port("cursor-agents", data, effects, origin) as p:
        session, view = p.open("list-agents")
        assert "Add your API key" in text(view) and not seen
        session, view = p.open("list-agents", preferences=KEY)
        assert "could not be read" in text(view)
        no_secret(data, view)
        mood["status"] = 401
        view = p.act(session, action(view, "Refresh"))
        assert "key was rejected" in text(view)
        mood["status"] = None
        view = p.act(session, action(view, "Refresh"))
        assert titles(view) == ["Агент a", "Агент b"] and "PR 42" in text(view), view
        view = p.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        assert titles(view) == ["Агент a", "Агент b", "Агент c"]
        view = p.act(session, action(view, "Show Details"))
        assert "acme/app #42" in text(view)
        first, second = items(view)[:2]
        p.act(session, action(view, "Open Pull Request", second))
        assert opened(p).endswith("/pull/42")
        p.act(session, action(view, "Open in Cursor", first))
        assert opened(p).startswith("cursor://") and opened(p).endswith("bcId=bc_a")
        p.act(session, action(view, "Launch New Agent"))
        talk = p.act(session, action(view, "Show Conversation", first))
        assert "Сделай" in text(talk) and "Готово 👋" in text(talk)
        form = p.act(session, action(talk, "Send Follow-Up"))
        field = items(form, "Form.TextArea")[0]["id"]
        p.act(session, action(form, "Send Follow-Up"), error="Type what", **{field: ""})
        count = len(seen)
        mood["answer"] = 0
        p.act(session, action(form, "Send Follow-Up"), **{field: "Дальше"})
        assert len(seen) == count, "nothing is sent without consent"
        mood["answer"] = 1
        view = p.act(session, action(form, "Send Follow-Up"), **{field: "Дальше"})
        sent = [call for call in seen[count:] if call[0] == "POST"]
        assert len(sent) == 1 and sent[0][2] == "/v0/agents/bc_a/followup" and json.loads(sent[0][5]) == {"prompt": {"text": "Дальше"}}
        view = p.act(session, action(view, "Delete Agent", items(view)[1]))
        assert mood["last"][:2] == ("DELETE", "/v0/agents/bc_b") and titles(view) == ["Агент a"]
        assert "Агент b" in text(asked[-1])


def test_cursor_launch(data):
    mood = {}
    with web(cursor(mood)) as (origin, seen), port("cursor-agents", data, {"host.dialog.confirm": {"response": 1}}, origin) as p:
        session, form = p.open("launch-agent", preferences=KEY)
        form = p.act(session, action(form, "Add Repository"), url="gitlab.com/x")
        assert items(form, "Form.TextField")[0]["error"]
        form = p.act(session, action(form, "Add Repository"), url="acme/app")
        ids = {item["id"].rsplit("-", 1)[0]: item["id"] for kind in ("TextArea", "TextField", "Dropdown", "FilePicker", "Checkbox")
               for item in items(form, f"Form.{kind}")}
        png = data / "картинка.png"
        png.write_bytes(b"\x89PNG\r\n\x1a\n" + struct.pack(">I4sIIB", 13, b"IHDR", 640, 480, 8))
        values = {ids["prompt"]: "--Исправь 👋", ids["repository"]: "https://github.com/acme/app", ids["model"]: "grok-x",
                  ids["ref"]: "", ids["branchName"]: "fix/one", ids["autoCreatePR"]: True, ids["images"]: [str(png)]}
        p.act(session, action(form, "Launch Agent"), error="Describe the task", **{**values, ids["prompt"]: " "})
        p.act(session, action(form, "Launch Agent"), error="not a PNG or JPEG", **{**values, ids["images"]: [str(__file__)]})
        mood["status"] = 429
        p.act(session, action(form, "Launch Agent"), error="rate limiting", **values)
        mood["status"] = None
        view = p.act(session, action(form, "Launch Agent"), **values)
        method, path, body = mood["last"]
        assert (method, path) == ("POST", "/v0/agents") and body["model"] == "grok-x"
        assert body["prompt"]["images"][0]["dimension"] == {"width": 640, "height": 480}
        assert body["source"] == {"repository": "https://github.com/acme/app"}
        assert body["target"] == {"autoCreatePr": True, "branchName": "fix/one"}
        p.act(session, action(view, "Open in Browser"))
        assert opened(p).endswith("bc_new")
        no_secret(data, view)
        session, form = p.open("launch-agent", preferences=KEY)
        assert [d["defaultValue"] for d in items(form, "Form.Dropdown")] == ["https://github.com/acme/app", "grok-x"]
        field = items(form, "Form.Dropdown")[0]["id"]
        form = p.act(session, action(form, "Forget This Repository"), **{field: "https://github.com/acme/app"})
        assert items(form, "Form.TextField")[0]["id"] == "url"


def test_cursor_menu(data):
    mood = {"b": "RUNNING"}
    with web(cursor(mood)) as (origin, _), port("cursor-agents", data, TRAY, origin) as p:
        p.open("menu-bar", preferences=KEY)
        assert menu(p)["title"] == "2" and SECRET not in text(p.calls)
        mood["b"] = "FINISHED"
        p.request("background.event", resourceId="menu-bar", actionId=entry(p, "Refresh"))
        assert menu(p)["title"] == "1"
        p.request("background.event", resourceId="menu-bar", actionId=entry(p, "PR 42"))
        assert opened(p).endswith("/pull/42")
        mood["status"] = 401
        p.request("background.event", resourceId="menu-bar", actionId=entry(p, "Refresh"))
        assert entry(p, "Cursor rejected the API key")
        mood["status"] = None
        p.request("background.event", resourceId="menu-bar", actionId=entry(p, "Refresh"))
        assert entry(p, "Агент a (running)")
        p.request("background.event", resourceId="menu-bar", actionId=entry(p, "Remove This Item"))
        no_secret(data)


# Gomander

def gomander(mood):
    def routes(method, host, path, query, headers, body):
        assert host == "localhost"
        if mood.get("gone"):
            return 503, "x"
        if path == "/discovery":
            return 200, {"app": "Gomander"}, JSON
        if method == "POST":
            mood["posts"].append(path)
            mood["on"] = path.endswith("/run")
            return 200, ""
        if path == "/commands":
            return 200, [{"id": "a b", "name": "Сервер 👋", "status": "running" if mood["on"] else "stopped"}], JSON
        if path == "/command-groups":
            return 200, [{"id": 7, "name": "All", "commands": 2, "runningCommands": 1 if mood["on"] else 0}], JSON
        return 404, ""
    return routes


def test_gomander(data):
    mood = {"gone": True, "on": False, "posts": [], "answer": 0}
    effects = {"host.dialog.confirm": lambda _: {"response": mood["answer"]}}
    with web(gomander(mood)) as (origin, _), port("gomander", data, effects, origin) as p:
        for command, name, path in [("manage-command", "Сервер 👋", "/commands/a%20b"), ("manage-command-group", "All", "/command-groups/7")]:
            mood.update(gone=True, on=False, posts=[], answer=0)
            session, view = p.open(command)
            assert titles(view, "List.EmptyView") == ["Gomander is not running"]
            mood["gone"] = False
            view = p.act(session, action(view, "Refresh"))
            assert titles(view) == [name]
            assert "root" not in p.refresh(session), "nothing changed"
            view = p.act(session, action(view, "Run"))
            assert mood["posts"] == [path + "/run"], mood["posts"]
            p.act(session, action(view, "Stop"))
            assert len(mood["posts"]) == 1, "stopping needs consent"
            mood["answer"] = 1
            view = p.act(session, action(view, "Stop"))
            assert mood["posts"][1:] == [path + "/stop"] and action(view, "Run")
            mood["on"] = True
            assert "green" in text(p.refresh(session)), "a change from outside appears"
            p.act(session, action(view, "Copy Name"))
            assert name in copied(p)


# Ray Code

def test_ray_code(data):
    with port("ray-code", data) as p:
        session, view = p.open("get-started")
        assert "Choose a workspace folder" in text(view)
        p.act(session, action(view, "Open Settings"))
        _, view = p.open("get-started", preferences={"workspaceRoot": str(data / "нет")})
        assert "was not found" in text(view)
        work = data / "Проект 👋"
        (work / ".git").mkdir(parents=True)
        session, view = p.open("get-started", preferences={"workspaceRoot": str(work), "autoEdit": True})
        labels = {l["title"]: l["text"] for l in items(view, "Detail.Metadata.Label")}
        assert labels == {"Folder": str(work), "Git Repository": "Yes", "Auto Edit": "On"}
        p.act(session, action(view, "Open Workspace Folder"))
        assert opened(p) == str(work)
        p.act(session, action(view, "Copy Path"))
        assert "Проект 👋" in copied(p)


# Is Agentic

REPORT = {
    "target": "https://example.com/", "display_target": "example.com", "report_url": "https://is-agentic.com/r/example.com",
    "score": 52.5, "score_label": "Fair", "scanned_at": "2026-01-02T03:04:05Z", "eligible_checks": 12,
    "score_breakdown": {"essential": {"earned": 10, "available": 40, "passing": 1, "total": 4}, "recommended": {}, "bonus": {"points": 1}},
    "issues": [{"name": "Robots *file*", "tier": "essential", "result": "fail", "details": "Нет файла 👋", "recommendation": "Add it"},
               {"name": LONG, "tier": "bonus", "result": "partial"}],
}


def test_is_agentic(data):
    mood = {"answer": (500, {}, JSON), "confirm": 0}

    def routes(method, host, path, query, headers, body):
        assert (host, path) == ("is-agentic.com", "/api/v1/report")
        return mood["answer"]

    effects = {"host.dialog.confirm": lambda _: {"response": mood["confirm"]}}
    with web(routes) as (origin, seen), port("is-agentic", data, effects, origin) as p:
        _, view = p.open("view-history")
        assert titles(view, "List.EmptyView") == ["No reports yet"]
        session, view = p.open("check-is-agentic")
        assert titles(view, "List.EmptyView") == ["Check a website"]
        view = p.search(session, "exam")
        assert not seen, "half an address sends nothing"
        view = p.search(session, "example.com")
        assert "could not be loaded" in text(view) and seen[0][3] == "url=https%3A%2F%2Fexample.com%2F", seen[0]
        mood["answer"] = (404, {"code": "report_not_found", "detail": "No report", "resolution": "Scan it"}, JSON)
        view = p.act(session, action(view, "Refresh"))
        assert "No finished report" in text(view)
        p.act(session, action(view, "Start a Scan on is-agentic.com"))
        assert opened(p).startswith("https://is-agentic.com")
        mood["answer"] = (200, REPORT, JSON)
        view = p.act(session, action(view, "Refresh"))
        assert titles(view)[0] == "example.com" and len(titles(view)) == 3
        issue = p.act(session, action(view, "Show Evidence and Advice", items(view)[1]))
        assert "Нет файла 👋" in text(issue)
        p.act(session, action(issue, "Copy Advice"))
        assert "Add it" in copied(p)
        view = p.act(session, issue["root"]["props"]["backActionId"])
        detail = p.act(session, action(view, "Show Details"))
        p.act(session, action(detail, "Copy Summary"))
        assert "52.5/100" in copied(p)
        _, view = p.open("check-is-agentic", arguments={"url": "example.com"})
        assert titles(view)[0] == "example.com"

        session, view = p.open("view-history")
        assert titles(view) == ["example.com"]
        shown = p.act(session, action(view, "Show Report"))
        assert titles(shown)[0] == "example.com"
        view = p.act(session, shown["root"]["props"]["backActionId"])
        p.act(session, action(view, "Clear History"))
        mood["confirm"] = 1
        view = p.act(session, action(view, "Remove From History"))
        assert titles(view) == []


# Backlog.md Manager

FAKE = r"""
const fs = require('fs');
const args = process.argv.slice(2);
fs.appendFileSync('calls.txt', JSON.stringify(args) + '\n');
if (fs.existsSync('broken')) { console.error('\nError: the backlog is damaged'); process.exit(1); }
if (fs.existsSync('stuck')) { setInterval(() => {}, 1000); return; }
const file = 'tasks.json';
const tasks = JSON.parse(fs.readFileSync(file, 'utf8'));
const save = () => fs.writeFileSync(file, JSON.stringify(tasks));
const option = name => { const at = args.indexOf(name); return at < 0 ? undefined : args[at + 1]; };
const row = t => (t.priority ? `[${t.priority.toUpperCase()}] ` : '') + `${t.id} - ${t.title}`;
const show = t => console.log([`File: ${t.file}`, '', `Task ${t.id} - ${t.title}`, '='.repeat(50), '', `Status: ○ ${t.status}`,
  ...(t.priority ? [`Priority: ${t.priority}`] : []), ...(t.labels ? [`Labels: ${t.labels}`] : []), '', 'Description:', '-'.repeat(50),
  t.description || 'No description provided', '', 'Acceptance Criteria:', '-'.repeat(50), '- [ ] #1 Works', ''].join('\n'));
const names = {'to do': 'To Do', 'in progress': 'In Progress', done: 'Done', blocked: 'Blocked'};
if (args[0] === 'search') {
  const found = tasks.filter(t => t.title.toLowerCase().includes((args.includes('--') ? args[args.length - 1] : args[1]).toLowerCase()));
  console.log(found.length ? 'Tasks:\n' + found.map(t => `  ${t.id} - ${t.title} (${t.status}) [score 0.5]`).join('\n') : 'No results found.');
} else if (args[1] === 'list') {
  for (const status of Object.values(names)) {
    const found = tasks.filter(t => t.status === status && (!option('--status') || names[option('--status')] === status)
      && (!option('--priority') || t.priority === option('--priority')));
    if (found.length) console.log(`${status}:\n` + found.map(t => '  ' + row(t)).join('\n') + '\n');
  }
} else if (args[1] === 'view') {
  const task = tasks.find(t => t.id === args[2]);
  if (!task) { console.error(`Task ${args[2]} not found.`); process.exit(1); }
  show(task);
} else if (args[1] === 'edit') {
  const task = tasks.find(t => t.id === args[2]);
  if (option('--status')) task.status = names[option('--status')];
  for (const key of ['title', 'priority', 'description']) if (option('--' + key) !== undefined) task[key] = option('--' + key);
  if (option('--label')) task.labels = option('--label');
  if (args.includes('--remove-label')) task.labels = '';
  save(); show(task);
} else if (args[1] === 'create') {
  const task = {id: `TASK-${tasks.length + 1}`, title: args.includes('--') ? args[args.length - 1] : args[2], status: 'To Do',
    priority: option('--priority'), description: option('--description'), file: 'x'};
  tasks.push(task); save(); show(task);
}
"""


def backlog(data, *names):
    """Projects, and a `backlog` program installed the way npm does it."""
    tools = data / "tools"
    package = tools / "node_modules" / "backlog.md"
    package.mkdir(parents=True)
    (package / "cli.js").write_text(FAKE, encoding="utf-8")
    program(tools, "backlog", "exit 9\n", "#!/usr/bin/env node\n" + FAKE)
    folders = []
    for name in names:
        folder = data / name
        folder.mkdir()
        file = folder / "task-1.md"
        file.write_text("x", encoding="utf-8")
        tasks = [{"id": "TASK-1", "title": f"Первая: {name} 👋", "status": "To Do", "priority": "high", "labels": "a, b", "file": str(file)},
                 {"id": "TASK-2", "title": "Second", "status": "Done", "file": "elsewhere.txt"}]
        (folder / "tasks.json").write_text(json.dumps(tasks), encoding="utf-8")
        folders.append(folder)
    node = [] if os.name == "nt" else ["/opt/homebrew/opt/node/bin"]
    path = os.pathsep.join([str(tools), *node, os.environ["PATH"]])
    return folders, path, {"projectDirectories": ", ".join(map(str, folders))}


def commands(folder):
    return [json.loads(line) for line in (folder / "calls.txt").read_text(encoding="utf-8").splitlines()]


def test_backlog_list(data):
    (one, two), path, settings = backlog(data, "Один", "two words")
    with port("backlog-md-manager", data, PATH=path) as p:
        _, view = p.open("list-tasks")
        assert "Choose your projects" in text(view)
        _, view = p.open("list-tasks", preferences={**settings, "backlogPath": str(data / "nowhere")})
        assert "was not found" in text(view)
        (one / "broken").touch()
        session, view = p.open("list-tasks", preferences=settings)
        assert "the backlog is damaged" in text(view), view
        (one / "broken").unlink()
        view = p.act(session, action(view, "Refresh"))
        assert titles(view) == ["Первая: Один 👋", "Second"]
        assert [s["title"] for s in items(view, "List.Section")] == ["To Do · 1", "Done · 1"]
        view = p.act(session, action(view, "Set to In Progress", items(view)[0]))
        assert "In Progress · 1" in text(view) and "TASK-1 is now In Progress" in text(view)
        view = p.act(session, action(view, "Show Only Status Done"))
        assert titles(view) == ["Second"]
        view = p.act(session, action(view, "Show Only Priority High"))
        assert titles(view, "List.EmptyView") == ["No task matches the filter"]
        view = p.act(session, action(view, "Show Every Status"))
        view = p.act(session, action(view, "Show Every Priority"))
        view = p.act(session, picker(view)["actionId"], value=str(two))
        assert titles(view)[0] == "Первая: two words 👋"
        p.act(session, action(view, "Copy Task ID"))
        assert "TASK-1" in copied(p)
        _, view = p.open("list-tasks", preferences=settings)
        assert titles(view)[0] == "Первая: two words 👋", "the project is remembered"


def test_backlog_edit(data):
    (one,), path, settings = backlog(data, "one")
    with port("backlog-md-manager", data, PATH=path) as p:
        session, view = p.open("list-tasks", preferences=settings)
        assert "searchBarAccessory" not in view["root"]["props"]
        task = p.act(session, action(view, "Show Task"))
        assert "Works" in text(task) and "No description" not in text(task)
        p.act(session, action(task, "Open Task File"))
        assert opened(p) == str(one / "task-1.md")
        form = p.act(session, action(task, "Edit Task"))
        fields = {}
        for kind in ("TextField", "TextArea", "Dropdown"):
            for item in items(form, f"Form.{kind}"):
                fields[item["id"].split("-")[0]] = (item["id"], item["defaultValue"])
        same = {key: value for key, value in fields.values()}
        p.act(session, action(form, "Save Changes"), error="Nothing was changed", **same)
        p.act(session, action(form, "Save Changes"), error="cannot remove the priority", **{**same, fields["priority"][0]: ""})
        again = p.act(session, action(form, "Save Changes"), **{**same, fields["title"][0]: " "})
        assert items(again, "Form.TextField")[0]["error"]
        form = again
        ids = {item["id"].split("-")[0]: item["id"] for kind in ("TextField", "TextArea", "Dropdown") for item in items(form, f"Form.{kind}")}
        same = {item["id"]: item["defaultValue"] for kind in ("TextField", "TextArea", "Dropdown") for item in items(form, f"Form.{kind}")}
        many = 'Line one\nСтрока "два" %PATH% & more'
        view = p.act(session, action(form, "Save Changes"), **{**same, ids["title"]: "-New", ids["description"]: many, ids["labels"]: "", ids["status"]: "done"})
        assert "TASK-1 saved" in text(view), view
        edit = next(c for c in reversed(commands(one)) if c[1] == "edit")
        assert edit == ["task", "edit", "TASK-1", "--title", "-New", "--status", "done", "--remove-label", "a", "--remove-label", "b",
                        "--description", many, "--plain"], edit
        view = p.act(session, view["root"]["props"]["backActionId"])
        assert "-New" in titles(view)
        task = p.act(session, action(view, "Show Task", next(i for i in items(view) if i["title"] == "Second")))
        p.act(session, action(task, "Open Task File"), error="was not found")


def test_backlog_search(data):
    (one,), path, settings = backlog(data, "one")
    with port("backlog-md-manager", data, PATH=path) as p:
        session, view = p.open("search-tasks", preferences=settings)
        assert not (one / "calls.txt").exists() and titles(view) == []
        view = p.search(session, "первая")
        assert titles(view) == ["Первая: one 👋"]
        view = p.search(session, "--help")
        assert titles(view, "List.EmptyView") == ["Nothing was found"]
        assert commands(one)[-1] == ["search", "--type", "task", "--plain", "--", "--help"]
        (one / "broken").touch()
        view = p.search(session, "sec")
        assert "damaged" in text(view)
        (one / "broken").unlink()
        view = p.act(session, action(view, "Refresh"))
        assert titles(view) == ["Second"]
        task = p.act(session, action(view, "Show Task"))
        view = p.act(session, action(task, "Set to Blocked"))
        assert "Blocked" in text(view) and "TASK-2" in text(view)
        view = p.act(session, view["root"]["props"]["backActionId"])
        assert titles(view) == ["Second"]


def test_backlog_create(data):
    (one, two), path, settings = backlog(data, "one", "two")
    with port("backlog-md-manager", data, PATH=path) as p:
        session, form = p.open("create-task", preferences=settings)

        def ids(form):
            kinds = ("TextField", "TextArea", "Dropdown", "Checkbox", "FilePicker")
            return {item["id"].split("-")[0]: item["id"] for kind in kinds for item in items(form, f"Form.{kind}")}

        first = ids(form)
        assert {"ac0", "ref0", "doc0"} <= set(first) and "dod0" not in first
        form = p.act(session, action(form, "Create Task"), **{first["title"]: ""})
        assert next(f for f in items(form, "Form.TextField") if f["id"] == first["title"])["error"]
        form = p.act(session, action(form, "Add Acceptance Criterion"))
        form = p.act(session, action(form, "Add Definition of Done Item"))
        form = p.act(session, action(form, "Remove Last Documentation Link"))
        now = ids(form)
        assert {"ac0", "ac1", "dod0"} <= set(now) and "doc0" not in now and now["title"] == first["title"]
        shot = data / "снимок.png"
        shot.write_text("x", encoding="utf-8")
        values = {now["title"]: "--draft", now["description"]: "Два\nслова", now["project"]: str(two), now["priority"]: "high",
                  now["labels"]: " a , b,", now["ac0"]: "Works", now["ac1"]: "", now["dod0"]: "Tested", now["isDraft"]: True,
                  now["dependsOn"]: "task-1", now["attachments"]: [str(shot), str(data / "gone.png")]}
        (two / "broken").touch()
        p.act(session, action(form, "Create Task"), error="damaged", **values)
        (two / "broken").unlink()
        view = p.act(session, action(form, "Create Task"), **values)
        assert "TASK-3 was created" in text(view).replace("\\", ""), view
        assert commands(two)[-1] == ["task", "create", "--description", "Два\nслова", "--priority", "high", "--labels", "a,b",
                                     "--depends-on", "task-1", "--ac", "Works", "--dod", "Tested", "--ref", str(shot),
                                     "--draft", "--plain", "--", "--draft"], commands(two)[-1]
        assert not (one / "calls.txt").exists()
        p.act(session, action(view, "Copy Task ID"))
        task = p.act(session, action(view, "Show Task"))
        form = p.act(session, task["root"]["props"]["backActionId"])
        assert form["root"]["type"] == "Form"
        assert ids(form)["title"] != first["title"], "a new task starts with empty fields"


if __name__ == "__main__":
    run(globals())
