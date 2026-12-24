"""Run the compiled workers against protocol-1 frames emitted by the beta.24 host."""

import argparse
import hashlib
import json
import os
import subprocess
from contextlib import contextmanager
from datetime import date, datetime
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from queue import Queue
from tempfile import TemporaryDirectory
from threading import Thread
from urllib.parse import parse_qs, urlsplit
from uuid import uuid4

ROOT = Path(__file__).resolve().parents[1]
TARGET = "x86_64-pc-windows-msvc" if os.name == "nt" else "aarch64-apple-darwin"
PINS = {item["slug"]: item for item in json.loads((ROOT / "source-pins.json").read_bytes())}
VIDEO = "Fixture1234"
PERPLEXITY = "synthetic-pplx-test-value"
ANTHROPIC = "synthetic-anthropic-test-value"
PROVIDER_KEYS = [PERPLEXITY, ANTHROPIC]
SELECTED = "Synthetic selected text"
CAPTIONS = "Synthetic captions describe a bicycle repair."
SUMMARY = "Fixture answer generated from the synthetic material."
YOUTUBE = "summarize-youtube-video-with-ai"


def properties(view):
    return view["root"]["props"]


def action(view, title):
    return next(item["id"] for item in view["actions"] if item["title"] == title)


def markdown(view):
    return properties(view)["markdown"]


def fields(view):
    return {item["props"]["id"]: item["props"].get("defaultValue")
            for item in view["root"]["children"] if "id" in item["props"]}


def rows(view):
    return [item["props"] for item in view["root"]["children"] if item["type"] == "List.Item"]


class Worker:
    def __init__(self, bin_dir, slug, work, origin):
        self.manifest = json.loads((ROOT / slug / "extension.json").read_bytes())
        self.slug = slug
        self.work = work / slug
        self.work.mkdir(exist_ok=True)
        self.path = bin_dir / (slug + (".exe" if os.name == "nt" else ""))
        self.frames = Queue()
        self.effects = []
        self.commands = set()
        self.env = {key: os.environ[key] for key in ("SystemRoot", "WINDIR", "PATH") if key in os.environ}
        self.env["TEZBAR_PROMPT_TOOLS_FIXTURE"] = origin
        self.env["TEMP"] = self.env["TMP"] = str(self.work)

    def frame(self):
        result = self.frames.get(timeout=20)
        if isinstance(result, Exception):
            raise result
        serialized = json.dumps(result)
        assert all(secret not in serialized for secret in PROVIDER_KEYS), "Provider credential in a protocol frame"
        return result

    def __enter__(self):
        original = (ROOT / "upstream" / self.slug / "package.json").read_bytes()
        pin = PINS[self.slug]
        assert hashlib.sha256(original).hexdigest() == pin["manifestSha256"]
        commands = [{key: item[key] for key in ("name", "mode")} for item in self.manifest["commands"]]
        assert commands == pin["upstreamCommands"]
        assert sorted(item["name"] for item in commands) == pin["ordinaryCommandIds"]
        info = json.loads(subprocess.check_output([self.path, "--protocol-info"], env=self.env, timeout=10))
        assert info["commands"] == [item["name"] for item in commands], info
        self.process = subprocess.Popen([self.path], env=self.env, stdin=subprocess.PIPE, stdout=subprocess.PIPE)

        def collect():
            try:
                for line in self.process.stdout:
                    self.frames.put(json.loads(line))
            except Exception as failure:
                self.frames.put(failure)
            finally:
                self.frames.put(EOFError(self.slug))

        Thread(target=collect, daemon=True).start()
        try:
            hello = self.frame()
            assert (hello["type"], hello["protocol"], hello["id"], hello["version"]) == (
                "hello", 1, pin["nativeId"], self.manifest["version"])
            assert self.request("initialize", protocol=1, extensionId=hello["id"], platform=TARGET,
                                packageDir=str(ROOT / self.slug), dataDir=str(self.work), tempDir=str(self.work),
                                reason="command", grantedCapabilities=self.manifest["capabilities"])["ready"]
        except BaseException:
            self.close()
            raise
        return self

    def close(self):
        if self.process.poll() is None:
            self.process.kill()
            self.process.wait(timeout=5)
        self.process.stdin.close()
        self.process.stdout.close()

    def __exit__(self, kind, *_):
        try:
            if kind is None:
                self.request("shutdown")
                assert self.process.wait(timeout=10) == 0
        finally:
            self.close()

    def send(self, value):
        self.process.stdin.write((json.dumps(value) + "\n").encode())
        self.process.stdin.flush()

    def request(self, method, error=None, **params):
        request_id = "h:" + str(uuid4())
        self.send(dict(type="request", id=request_id, method=method, params=params))
        while True:
            frame = self.frame()
            if frame["type"] == "request":
                target = frame["method"]
                assert target.removeprefix("host.") in self.manifest["capabilities"], frame
                self.effects.append((target, frame["params"]))
                result = {
                    "host.selection.read": SELECTED,
                    "host.ai.ask": SUMMARY,
                    "host.clipboard.write": {"ok": True},
                    "host.shell.open": {"ok": True},
                }[target]
                self.send(dict(type="response", id=frame["id"], result=result))
            elif frame["type"] == "response":
                assert frame["id"] == request_id, frame
                if error:
                    assert error in frame["error"]["message"], frame
                    return None
                assert "error" not in frame, frame
                return frame["result"]
            else:
                assert frame["type"] in ("cancel", "event"), frame

    def launch(self, command, session=None, preferences=None, arguments=None):
        self.commands.add(command)
        session = session or command
        return self.request("session.open", sessionId=session, commandName=command,
                            preferences=preferences or {}, argumentValues=arguments or {})

    def call(self, session, operation, error=None, **payload):
        return self.request("session.call", error=error, sessionId=session,
                            operation="extension:" + operation, payload=payload)

    def act(self, session, view, title, error=None, **values):
        return self.call(session, "invoke-action", error=error, actionId=action(view, title), formValues=values)

    def dispose(self, session):
        assert self.request("session.dispose", sessionId=session)["mode"] == "unchanged"

    def check_coverage(self):
        assert self.commands == set(PINS[self.slug]["ordinaryCommandIds"]), self.commands


@contextmanager
def loopback():
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def reply(self, payload, status=200, location=None):
            body = payload if isinstance(payload, bytes) else json.dumps(payload).encode()
            self.send_response(status)
            if location:
                self.send_header("Location", location)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self):
            target = urlsplit(self.path)
            self.server.calls.append(("GET", target.path))
            assert not self.headers.get("Authorization") and not self.headers.get("Cookie")
            query = parse_qs(target.query)
            if target.path == "/watch":
                assert query == {"v": [VIDEO]}, query
                caption = f"https://www.youtube.com/api/timedtext?v={VIDEO}&fmt=xml"
                player = {"captions": {"playerCaptionsTracklistRenderer": {"captionTracks": [
                    {"languageCode": "en", "baseUrl": caption}]}}, "videoDetails": {"title": "Fixture Video"}}
                source = "<html><script>var ytInitialPlayerResponse = " + json.dumps(player) + ";</script></html>"
                self.reply(source.encode())
            elif target.path == "/api/timedtext":
                assert query == {"v": [VIDEO], "fmt": ["json3"]}, query
                self.reply({"events": [{"segs": [{"utf8": CAPTIONS}]}]})
            else:
                self.reply({}, 404)

        def do_POST(self):
            target = urlsplit(self.path)
            length = int(self.headers["Content-Length"])
            assert 0 < length <= 250_000
            data = json.loads(self.rfile.read(length))
            self.server.calls.append(("POST", target.path, data))
            if target.path == "/v1/agent":
                assert self.headers.get("Authorization") == "Bearer " + PERPLEXITY
                assert self.headers.get("x-api-key") is None
                assert data["stream"] is False and data["input"][-1]["role"] == "user"
                message = data["input"][-1]["content"]
                if message == "redirect":
                    return self.reply({}, 307, f"http://127.0.0.1:{self.server.server_port}/redirected")
                if message == "rate":
                    return self.reply({"message": PERPLEXITY}, 429)
                if message == "invalid":
                    return self.reply(b"not JSON")
                if message == "reflect":
                    return self.reply({"output_text": PERPLEXITY})
                return self.reply({"output": [
                    {"type": "message", "content": [{"type": "output_text", "text": SUMMARY}]},
                    {"type": "search_results", "results": [{"id": 1, "url": "https://example.com/fixture"},
                        {"id": 2, "url": "http://127.0.0.1/private"}]}], "usage": {"cost": {"total_cost": 0.001}}})
            if target.path == "/v1/messages":
                assert self.headers.get("x-api-key") == ANTHROPIC
                assert self.headers.get("anthropic-version") == "2023-06-01"
                assert self.headers.get("Authorization") is None
                assert data["model"] == "synthetic-claude-test"
                assert CAPTIONS in data["messages"][-1]["content"]
                return self.reply({"content": [{"type": "text", "text": SUMMARY}]})
            if target.path == "/api/chat":
                assert not self.headers.get("Authorization") and not self.headers.get("x-api-key")
                assert data["stream"] is False
                return self.reply({"message": {"content": SUMMARY}, "done": True})
            self.reply({}, 404)

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as service:
        service.calls = []
        thread = Thread(target=service.serve_forever, daemon=True)
        thread.start()
        try:
            yield f"http://127.0.0.1:{service.server_port}", service.calls
        finally:
            service.shutdown()
            thread.join(timeout=5)


def test_usage(worker):
    view = worker.launch("ccusage")
    form = worker.act("ccusage", view, "Import Usage Report")
    worker.act("ccusage", form, "Import Report", error="aggregate report", report='{"message":"synthetic"}')
    today = date.today().isoformat()
    report = {"daily": [{"date": today, "inputTokens": 50, "outputTokens": 40, "cacheReadTokens": 10,
        "totalCost": 1.26, "messages": ["DROP SYNTHETIC MESSAGE"],
        "modelBreakdowns": [{"modelName": "fixture-model", "totalTokens": 100, "cost": 1.26}]}],
        "sessions": [{"sessionId": "synthetic-session", "totalTokens": 100, "totalCost": 1.26}],
        "monthly": [{"month": today[:7], "totalCost": 4.12, "totalTokens": 800}]}
    view = worker.act("ccusage", form, "Import Report", report=json.dumps(report))
    assert "100 tokens" in rows(view)[0]["subtitle"]
    assert "DROP SYNTHETIC MESSAGE" not in (worker.work / "aggregate-usage/storage.json").read_text()
    worker.act("ccusage", view, "Copy Usage")
    view = worker.act("ccusage", view, "Usage Section", value="sessions")
    assert rows(view)[0]["title"] == "synthetic-session"
    view = worker.act("ccusage", view, "Usage Section", value="models")
    assert rows(view)[0]["title"] == "fixture-model"
    stats = worker.launch("claude-code-stats", preferences={"subtitleTemplate": "{dailyCost}, {monthlyTokens}, {usageLimit}"})
    assert stats["mode"] == "no-view" and stats["message"] == "$1.26, 800, —", stats
    menu = worker.launch("menubar-ccusage")
    assert properties(menu)["title"] == "Claude $1.26"
    updated = worker.call("menubar-ccusage", "refresh-session")
    assert updated["root"]["type"] == "MenuBarExtra"
    worker.dispose("ccusage")

    projects = worker.work / "fixture-projects"
    project = projects / "synthetic-project"
    project.mkdir(parents=True)
    timestamp = datetime.now().astimezone().isoformat()
    fixture = {"type": "assistant", "timestamp": timestamp, "requestId": "req-fixture", "sessionId": "local-fixture",
               "message": {"id": "msg-fixture", "model": "fixture-local-model", "content": "PRIVATE FIXTURE TEXT",
                           "usage": {"input_tokens": 9, "output_tokens": 2, "cache_read_input_tokens": 4}}}
    final = {**fixture, "message": {**fixture["message"], "usage": {**fixture["message"]["usage"], "output_tokens": 7}}}
    log = project / "fixture.jsonl"
    original = "\n".join(map(json.dumps, [fixture, final, {**final, "type": "user"}])) + "\n"
    log.write_text(original, encoding="utf-8")
    prefs = {"usageLogsDirectory": str(projects), "subtitleTemplate": "{dailyTokens} / {dailyCost}"}
    live = worker.launch("ccusage", session="usage-live", preferences=prefs)
    assert "20 tokens" in rows(live)[0]["subtitle"] and "cost unavailable" in rows(live)[0]["subtitle"]
    assert "PRIVATE FIXTURE TEXT" not in json.dumps(live)
    stats = worker.launch("claude-code-stats", session="stats-live", preferences=prefs)
    assert stats["message"] == "20 / —", stats
    assert log.read_text(encoding="utf-8") == original
    assert "local-fixture" not in (worker.work / "aggregate-usage/storage.json").read_text(encoding="utf-8")
    worker.dispose("usage-live")

    mirrored = {**final, "sessionId": "mirrored-session"}
    priced = {**fixture, "requestId": "req-priced", "costUSD": 1.25}
    (project / "z-mirror.jsonl").write_text(
        "\n".join(map(json.dumps, [mirrored, priced])) + "\n", encoding="utf-8"
    )
    combined = worker.launch("ccusage", session="usage-combined", preferences=prefs)
    assert "35 tokens" in rows(combined)[0]["subtitle"]
    assert "cost unavailable" in rows(combined)[0]["subtitle"]
    worker.dispose("usage-combined")


def test_perplexity(worker, calls, production):
    commands = [item["name"] for item in worker.manifest["commands"]]
    for command in commands:
        prefs = {} if production else {"apikey": PERPLEXITY}
        options = {"query": "Synthetic initial question"} if command in ("ask", "coding") else None
        view = worker.launch(command, preferences=prefs, arguments=options)
        if options:
            assert fields(view)["input"] == options["query"]
        assert view["root"]["type"] == "Form"
        assert len(calls) == (0 if production else commands.index(command))
        view = worker.act(command, view, "Use Selected Text")
        assert SELECTED in fields(view)["input"]
        if production:
            worker.act(command, view, "Send to Perplexity", error="Perplexity API key", input=SELECTED)
        else:
            value = {"input": SELECTED}
            if command == "custom":
                value["instructions"] = "Explain in synthetic terms."
            answer = worker.act(command, view, "Send to Perplexity", **value)
            assert SUMMARY in markdown(answer) and "Source 1" in markdown(answer)
            assert "127.0.0.1" not in markdown(answer)
            assert calls[-1][2]["input"][-1]["content"] == SELECTED
            if command == "custom":
                assert calls[-1][2]["instructions"] == value["instructions"]
    if production:
        return
    chat = worker.launch("aiChat", session="chat", preferences={"apikey": PERPLEXITY, "model_chat": "sonar-reasoning"})
    answer = worker.act("chat", chat, "Send to Perplexity", input="First question")
    assert calls[-1][2]["preset"] == "low"
    worker.act("chat", answer, "Open Source 1")
    assert worker.effects[-1] == ("host.shell.open", {"target": "https://example.com/fixture"})
    follow_up = worker.act("chat", answer, "Ask a Follow-up")
    worker.act("chat", follow_up, "Send to Perplexity", input="Second question")
    assert [item["role"] for item in calls[-1][2]["input"]] == ["user", "assistant", "user"]
    worker.act("chat", answer, "Open Source 1", error="no longer available")
    for message, error in [("redirect", "HTTP 307"), ("rate", "HTTP 429"), ("invalid", "invalid JSON"),
                           ("reflect", "unsafe response")]:
        form = worker.launch("ask", session=message, preferences={"apikey": PERPLEXITY})
        worker.act(message, form, "Send to Perplexity", error=error, input=message)
    assert all(item[1] != "/redirected" for item in calls)


def test_promptlab(worker, calls, origin):
    create = worker.launch("create-command")
    saved = worker.act("create-command", create, "Save Command", name="Fixture Command", category="Fixture",
                       prompt="Treat as sample. {{input}} / {{selectedText}}", favorited=True)
    assert rows(saved)[0]["title"] == "Fixture Command"
    search = worker.launch("search-commands", arguments={"commandName": "Fixture Command"})
    form = worker.act("search-commands", search, "Review Template")
    form = worker.act("search-commands", form, "Use Selected Text")
    assert fields(form)["selectedText"] == SELECTED
    result = worker.act("search-commands", form, "Run Template", input="sample {{selectedText}}", selectedText="reviewed")
    assert SUMMARY in markdown(result)
    assert worker.effects[-1][0] == "host.ai.ask"
    assert "sample {{selectedText}} / reviewed" in worker.effects[-1][1]["prompt"]
    discover = worker.launch("discover-commands")
    installed = worker.act("discover-commands", discover, "Install Template")
    assert any(item["title"] == "Summarize Notes" for item in rows(installed))
    imports = worker.launch("import-commands")
    legacy = {"Export Name": json.dumps({"name": "Fixture Command", "prompt": "Legacy {{input}}",
              "actionScript": "DROPPED SYNTHETIC SCRIPT"})}
    after = worker.act("import-commands", imports, "Import Commands", json=json.dumps(legacy), overwrite=False)
    assert any(item["title"] == "Fixture Command 2" for item in rows(after))
    assert "DROPPED SYNTHETIC SCRIPT" not in (worker.work / "promptlab/storage.json").read_text()
    menu = worker.launch("menubar-item")
    assert menu["root"]["type"] == "MenuBarExtra"
    assert any(item["props"]["title"] == "Fixture Command" for item in menu["root"]["children"])
    chat = worker.launch("chat", arguments={"initialQuery": "Initial fixture"})
    assert fields(chat)["input"] == "Initial fixture"
    initial = worker.act("chat", chat, "Send Message", input="One")
    continuation = worker.act("chat", initial, "Follow Up")
    worker.act("chat", continuation, "Send Message", input="Two")
    assert "user: One" in worker.effects[-1][1]["prompt"]
    model_list = worker.launch("manage-models")
    add = worker.act("manage-models", model_list, "Add Local Model")
    worker.act("manage-models", add, "Save Model", error="loopback", name="External", model="fake",
               endpoint="http://example.com:1234")
    models = worker.act("manage-models", add, "Save Model", name="Fixture Local", endpoint=origin, model="synthetic-local")
    assert any("Default" in item["subtitle"] for item in rows(models) if item["title"] == "Fixture Local")
    chat = worker.launch("chat", session="local-chat")
    response = worker.act("local-chat", chat, "Send Message", input="Synthetic local request")
    assert SUMMARY in markdown(response) and calls[-1][1] == "/api/chat"
    assert calls[-1][2]["model"] == "synthetic-local"


def test_youtube(worker, calls, origin, production):
    history = worker.launch("summarizeVideoHistory")
    assert not rows(history)
    setup = worker.launch("summarizeVideoWithOpenAI", arguments={"video": VIDEO})
    assert "unavailable" in markdown(setup)
    ollama = worker.launch("summarizeVideoWithOllama", arguments={"video": VIDEO},
                           preferences={"ollamaEndpoint": origin, "ollamaModel": "synthetic-local"})
    invalid = "https://www.youtube.com.evil.test/watch?v=" + VIDEO
    worker.act("summarizeVideoWithOllama", ollama, "Fetch Public Captions", error="standard YouTube URL", video=invalid)
    if not production:
        start = len(calls)
        ollama = worker.act("summarizeVideoWithOllama", ollama, "Fetch Public Captions", video=VIDEO)
        assert fields(ollama)["transcript"] == CAPTIONS
        assert calls[start:] == [("GET", "/watch"), ("GET", "/api/timedtext")]
    result = worker.act("summarizeVideoWithOllama", ollama, "Summarize Transcript", video=VIDEO, transcript=CAPTIONS, save=True)
    assert SUMMARY in markdown(result)
    worker.act("summarizeVideoWithOllama", result, "Copy Summary")
    assert worker.effects[-1][1] == {"text": SUMMARY}
    form = worker.act("summarizeVideoWithOllama", result, "Ask a Follow-up")
    result = worker.act("summarizeVideoWithOllama", form, "Send Question", question="What was described?")
    assert "What was described?" in markdown(result)
    history = worker.call("summarizeVideoHistory", "refresh-session")
    assert len(rows(history)) == 1 and rows(history)[0]["subtitle"] == "local Ollama"
    saved = worker.act("summarizeVideoHistory", history, "View Summary")
    assert SUMMARY in markdown(saved)
    assert CAPTIONS not in (worker.work / "youtube-summary-history/storage.json").read_text()
    history = worker.act("summarizeVideoHistory", saved, "Back to History")
    assert not rows(worker.act("summarizeVideoHistory", history, "Delete Summary"))
    host = worker.launch("summarizeVideoWithRaycast")
    result = worker.act("summarizeVideoWithRaycast", host, "Summarize Transcript", video=VIDEO, transcript=CAPTIONS)
    assert SUMMARY in markdown(result) and worker.effects[-1][0] == "host.ai.ask"
    prefs = {} if production else {"anthropicApiToken": ANTHROPIC, "anthropicModel": "synthetic-claude-test"}
    anthropic = worker.launch("summarizeVideoWithAnthropic", preferences=prefs)
    if production:
        worker.act("summarizeVideoWithAnthropic", anthropic, "Summarize Transcript", error="Anthropic API key",
                   video=VIDEO, transcript=CAPTIONS)
    else:
        result = worker.act("summarizeVideoWithAnthropic", anthropic, "Summarize Transcript", video=VIDEO, transcript=CAPTIONS)
        assert SUMMARY in markdown(result) and calls[-1][1] == "/v1/messages"


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("bins", type=Path)
    parser.add_argument("--production-smoke", action="store_true")
    args = parser.parse_args()
    verification = ROOT / "verification"
    verification.mkdir(exist_ok=True)
    with TemporaryDirectory(dir=verification) as folder, loopback() as (origin, calls):
        handlers = [
            ("ccusage", lambda w: test_usage(w)),
            ("perplexity-api", lambda w: test_perplexity(w, calls, args.production_smoke)),
            ("promptlab", lambda w: test_promptlab(w, calls, origin)),
            (YOUTUBE, lambda w: test_youtube(w, calls, origin, args.production_smoke)),
        ]
        for slug, test in handlers:
            with Worker(args.bins.resolve(), slug, Path(folder), origin) as worker:
                test(worker)
                worker.check_coverage()
                for store in worker.work.rglob("storage.json"):
                    assert not any(secret in store.read_text(encoding="utf-8") for secret in PROVIDER_KEYS)
            print(f"PASS {slug}: {len(PINS[slug]['ordinaryCommandIds'])} beta.24 JSONL commands")
        if args.production_smoke:
            assert all(item[1] == "/api/chat" for item in calls), calls
        print(f"PASS {len(calls)} bounded loopback requests")


if __name__ == "__main__":
    main()

