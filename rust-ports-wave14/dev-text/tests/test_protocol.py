"""Protocol tests for the dev-text lane. Run through tools/verify.py."""
from contextlib import contextmanager
from hashlib import sha256
import hmac
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import sys
from threading import Thread
import time

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, run, titles, web  # noqa: E402

BINS = sys.argv[1]


def port(slug, data, effects=None, origin=None):
    return Port(BINS, LANE, slug, data, effects, origin)


def host(clipboard="", selection=None, files=None):
    """Synthetic host effects around one text. `box["clipboard"]` can be changed by a test."""
    box = {"clipboard": clipboard, "pasted": [], "visible": True}

    def write(params):
        box["clipboard"] = params["text"]
        return True

    def paste(params):
        box["pasted"].append(params["text"])
        return True

    def select(params):
        assert not box["visible"], "The selection can only be read while the window is hidden"
        found = selection if params["kind"] == "text" else files
        return found if found is not None else RuntimeError("Nothing is selected")

    def show(params):
        box["visible"] = params["visible"]
        return True

    def read(_):
        text = box["clipboard"]
        return RuntimeError("busy") if text is None else text

    return box, {"host.clipboard.read": read, "host.clipboard.write": write, "host.clipboard.pasteText": paste,
                 "host.selection.read": select, "host.window.visibility": show, "host.settings.open": True,
                 "host.shell.open": True}


def fields(view):
    """The fields of a form by id."""
    kinds = ["Form.TextArea", "Form.TextField", "Form.Dropdown", "Form.Checkbox"]
    return {field["id"]: field for kind in kinds for field in items(view, kind)}


def notes(view):
    return {note["title"]: note["text"] for note in items(view, "Form.Description")}


def markdown(view):
    return view["root"]["props"]["markdown"]


def row(view, title, at=0):
    return [item for item in items(view) if item["title"] == title][at]


def notice(reply):
    return " ".join(effect["title"] for effect in reply["effects"])


# String Formatter

def test_string_formatter_previews_copies_and_resets(data):
    box, effects = host()
    with port("string-formatter", data, effects) as app:
        session, view = app.open("format-string")
        assert fields(view)["decorator"]["value"] == "'" and fields(view)["removeDuplicates"]["value"] is True
        view = app.act(session, fields(view)["inputString"]["actionId"], value="b, имя👋,b")
        assert notes(view)["Preview Result"] == "'b','имя👋'" and notes(view)["Detected"] == "Comma (,)"
        assert "value" not in fields(view)["inputString"], "Typing must not be overwritten"
        view = app.act(session, fields(view)["decorator"]["actionId"], value="()")
        view = app.act(session, fields(view)["removeDuplicates"]["actionId"], value=False)
        assert notes(view)["Preview Result"] == "(b),(имя👋),(b)"
        app.act(session, action(view, "Copy Result"), inputString="1;2", decorator='"', outputSeparator="\n",
                separator="", removeChars="", removeDuplicates=True)
        assert box["clipboard"] == '"1"\n"2"'
        view = app.act(session, action(view, "Reset"))
        assert fields(view)["inputString"]["value"] == "" and "Detected" not in notes(view)
        app.act(session, action(view, "Copy Result"), error="nothing to copy")
        view = app.act(session, "inputString", value="x," * 100_000 + "y")
        assert notes(view)["Preview Result"] == "'x','y'"


# Trimmy

def test_trim_uses_selection_then_files_then_clipboard(data):
    box, effects = host("ls \\\n -la", selection="git status \\\n  --short")
    with port("trimmy", data, effects) as app:
        _, reply = app.open("trim")
        assert box["clipboard"] == "git status --short" and "Trimmed selected text" in json.dumps(reply)
    box, effects = host("ls \\\n -la", files=["/tmp/My Файл.txt"])
    with port("trimmy", data, effects) as app:
        app.open("trim")
        expected = "ls -la" if sys.platform == "win32" else '"/tmp/My Файл.txt"'
        assert box["clipboard"] == expected
    box, effects = host("ls \\\n -la", selection="other")
    with port("trimmy", data, effects) as app:
        app.open("trim", preferences={"preferSelectionFallback": False})
        assert box["clipboard"] == "ls -la" and "host.selection.read" not in [name for name, _ in app.calls]
        _, reply = app.open("trim", preferences={"preferSelectionFallback": False})
        assert "nothing changed" in json.dumps(reply)
    box, effects = host(" ")
    with port("trimmy", data, effects) as app:
        app.open("trim", error="no text on the clipboard")
        assert box["visible"], "A failure must be seen"


def test_trim_and_paste_pastes_once_and_leaves_the_clipboard(data):
    box, effects = host("docker run \\\n  -p 80:80 \\\n  nginx")
    with port("trimmy", data, effects) as app:
        app.open("trim-and-paste")
        assert box["pasted"] == ["docker run -p 80:80 nginx"] and "\n" in box["clipboard"]
        effects["host.clipboard.pasteText"] = False
        app.open("trim-and-paste", error="could not paste")


def test_preview_trim_shows_both_texts_and_remembers_the_level(data):
    box, effects = host("some words\nin ``` two lines")
    with port("trimmy", data, effects) as app:
        session, view = app.open("preview-trim")
        assert box["visible"] and "**Aggressiveness:** Normal" in markdown(view) and "Nothing had to be" in markdown(view)
        view = app.act(session, action(view, "Aggressiveness: High (eager)"))
        assert "some words in ``` two lines\n````" in markdown(view)
        app.act(session, action(view, "Copy Trimmed Result"))
        assert box["clipboard"] == "some words in ``` two lines"
        app.act(session, action(view, "Paste Trimmed Result"))
        app.act(session, action(view, "Copy Original Input"))
        assert box["pasted"] == ["some words in ``` two lines"] and box["clipboard"] == "some words\nin ``` two lines"
        box["clipboard"] = ""
        session, view = app.open("preview-trim")
        assert "Nothing to preview" in markdown(view)
        box["clipboard"] = "ls"
        view = app.act(session, action(view, "Try Again"))
        assert "**Aggressiveness:** High" in markdown(view) and "ls" in markdown(view)


# Clean Agent Text

def test_clean_replaces_the_clipboard(data):
    box, effects = host("╭────────────╮\n│ Привет 👋,  │\n│ all good.  │\n╰────────────╯")
    with port("clean-agent-text", data, effects) as app:
        _, reply = app.open("clean")
        assert box["clipboard"] == "Привет 👋, all good." and "Cleaned clipboard (text)" in json.dumps(reply)
        box["clipboard"] = "│ a = 1\n│   b = 2"
        app.open("clean", preferences={"mode": "code"})
        assert box["clipboard"] == "a = 1\n  b = 2"
        box["clipboard"] = "││\n──"
        app.open("clean", error="was not changed")
        assert box["clipboard"] == "││\n──"
        box["clipboard"] = ""
        app.open("clean", error="no text on the clipboard")
        box["clipboard"] = None
        app.open("clean", error="could not read the clipboard")


# Bash Commands

SHEET = [
    {"name": "ls -la", "command": "ls -la", "type": "file", "description": "List *all* files", "notes": "Try `ls -lh`\n```\nls\n```"},
    {"name": "grep -r", "command": "grep -r 'x' .", "type": "search", "description": "Search in folders"},
    {"name": "grep -r", "command": "grep -rn 'x' .", "type": "search", "description": "Search with line numbers"},
    {"name": "tail", "command": "tail -f log", "type": "file", "description": "Follow a file"},
]


def test_search_bash_commands_recovers_after_a_failure(data):
    answers = [(500, "x"), (429, "x"), (200, "not json"), (200, []), (200, SHEET)]
    with web(lambda *_: answers.pop(0)) as (origin, seen), port("bash-commands", data, {}, origin) as app:
        session, view = app.open("search-bash-commands")
        for _ in range(4):
            assert titles(view) == [] and items(view, "List.EmptyView")[0]["title"] == "Could not load the commands"
            assert items(view, "List.EmptyView")[0]["description"]
            view = app.act(session, action(view, "Refresh"))
        assert titles(view) == ["ls -la", "grep -r", "grep -r", "tail"], titles(view)
        assert seen[0][1] == "raw.githubusercontent.com"
        app.open("search-bash-commands")
        assert len(seen) == 5, "The saved copy is used"
        answers.append((503, "x"))
        view = app.act(session, action(view, "Refresh Commands"))
        assert len(titles(view)) == 4 and view["effects"][0]["style"] == "failure"


def test_search_bash_commands_filters_pins_and_remembers(data):
    box, effects = host()
    with web(lambda *_: (200, SHEET)) as (origin, _), port("bash-commands", data, effects, origin) as app:
        session, view = app.open("search-bash-commands")
        view = app.search(session, "GREP numbers")
        assert titles(view) == ["grep -r"]
        view = app.act(session, action(view, "Copy Command", row(view, "grep -r")))
        assert box["clipboard"] == "grep -rn 'x' ." and titles(view, "List.Section") == ["Recent"]
        view = app.search(session, "")
        assert titles(view, "List.Section") == ["Recent", "All (3)"]
        view = app.act(session, action(view, "Paste Command", row(view, "tail")))
        assert box["pasted"] == ["tail -f log"] and titles(view)[:2] == ["tail", "grep -r"]
        view = app.act(session, action(view, "Pin", row(view, "ls -la")))
        assert titles(view, "List.Section") == ["Pinned", "Recent", "All (1)"]
        view = app.act(session, action(view, "Show Detail"))
        detail = items(view, "List.Item.Detail")[0]["markdown"]
        assert "```bash\nls -la\n```" in detail and "List \\*all\\* files" in detail and "`ls -lh`" in detail
        view = app.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value="search")
        assert titles(view) == ["grep -r", "grep -r"]
        view = app.act(session, action(view, "Clear Recent"))
        assert titles(view, "List.Section") == ["All (2)"]
        view = app.search(session, "привет 👋")
        assert titles(view) == [] and items(view, "List.EmptyView")[0]["title"] == "No commands found"
        # A new session keeps the pin, the type and the detail pane.
        session, view = app.open("search-bash-commands")
        assert view["root"]["props"]["isShowingDetail"] and titles(view) == ["grep -r", "grep -r"]
        view = app.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value="all")
        view = app.act(session, action(view, "Unpin", row(view, "ls -la")))
        assert titles(view, "List.Section") == ["All (4)"]


# Choose a License

LICENSES = [{"key": "mit", "name": "MIT License", "spdx_id": "MIT"}, {"key": "lgpl-2.1", "name": "LGPL 2.1", "spdx_id": "LGPL-2.1"},
            {"key": "../bad", "name": "Bad", "spdx_id": "B"}]
MIT = {"key": "mit", "name": "MIT License", "spdx_id": "MIT", "description": "Short <b>and</b> simple", "implementation": "Add a file",
       "permissions": ["commercial-use"], "conditions": ["include-copyright"], "limitations": [], "body": "MIT License\n\n``` [year]\n"}


def test_index_lists_licenses_and_gives_their_text(data):
    box, effects = host()
    opened = []
    effects["host.shell.open"] = lambda params: opened.append(params["target"]) or True
    routes = {"/licenses": (200, LICENSES), "/licenses/mit": (200, MIT)}
    with web(lambda method, name, path, *_: routes[path]) as (origin, seen), port("choose-a-license", data, effects, origin) as app:
        session, view = app.open("index")
        assert titles(view) == ["MIT License", "LGPL 2.1", "GNU Lesser General Public License v3.0"]
        app.act(session, action(view, "Open in Browser", row(view, "MIT License")))
        assert opened == ["https://choosealicense.com/licenses/mit/"]
        view = app.act(session, action(view, "Show Details", row(view, "MIT License")))
        assert "````\nMIT License" in markdown(view) and "Short \\<b\\>" in markdown(view)
        labels = {label["title"]: label["text"] for label in items(view, "Detail.Metadata.Label")}
        assert labels["Allows"] == "Commercial use" and labels["Excludes"] == "None"
        app.act(session, action(view, "Copy License Text"))
        app.act(session, action(view, "Paste License Text"))
        assert box["clipboard"] == MIT["body"] and box["pasted"] == [MIT["body"]]
        view = app.act(session, view["root"]["props"]["backActionId"])
        app.act(session, action(view, "Show Details", row(view, "MIT License")))
        assert [call[2] for call in seen] == ["/licenses", "/licenses/mit"], "Answers are saved"


def test_index_recovers_after_failures(data):
    answers = [(403, {}), (500, "x"), (200, "{"), (200, []), (200, LICENSES), (404, {}), (429, {}), (200, {"body": ""}), (200, MIT)]
    with web(lambda *_: answers.pop(0)) as (origin, _), port("choose-a-license", data, {}, origin) as app:
        session, view = app.open("index")
        assert "only a few requests per hour" in markdown(view)
        for _ in range(4):
            assert "Could not load the licenses" in markdown(view)
            view = app.act(session, action(view, "Refresh"))
        view = app.act(session, action(view, "Show Details", row(view, "MIT License")))
        for _ in range(3):
            assert "Could not load this license" in markdown(view)
            view = app.act(session, action(view, "Refresh"))
        assert "MIT License" in markdown(view) and answers == []


# Bit Parser

def test_parse_bit_shows_every_bit(data):
    box, effects = host(" 0b11 ")
    with port("bit-parser", data, effects) as app:
        session, view = app.open("parse-bit", arguments={"value": "0x8103"})
        assert fields(view)["value"]["value"] == "0x8103"
        chosen = {"value": "0x8103", "base": "auto", "width": "16", "order": "high-first", "map": "8=Связь\nbit 0: Door"}
        view = app.act(session, action(view, "Parse Bits"), **chosen)
        assert titles(view, "List.Section") == ["Value", "Bits Set to 1 (4)", "All Bits"] and len(items(view)) == 1 + 4 + 16
        app.act(session, action(view, "Copy This Bit", row(view, "bit8")))
        assert box["clipboard"] == "bit8: Связь = 1"
        app.act(session, action(view, "Paste Full Report", row(view, "0x8103")))
        assert box["pasted"][0].startswith("DEC: 33027\nHEX: 0x8103\nBIN: 1000 0001 0000 0011")
        view = app.act(session, view["root"]["props"]["backActionId"])
        assert fields(view)["map"]["value"] == chosen["map"], "The input is kept"
        box["clipboard"] = " 0b11 "
        view = app.act(session, action(view, "Paste from Clipboard"), **chosen)
        assert fields(view)["value"]["value"] == "0b11"
        for wrong, reason in [("👋", "decimal value"), ("", "Enter a value"), ("9" * 5000, "does not fit")]:
            view = app.act(session, action(view, "Parse Bits"), **{**chosen, "value": wrong})
            assert reason in fields(view)["value"]["error"]
        view = app.act(session, action(view, "Use Example"))
        assert fields(view)["value"]["value"] and "error" not in fields(view)["value"]


# Easy Variable

YOUDAO = '<style>.trans-content{}</style><div class="trans-ce"><a>user&nbsp;name</a><a>username</a></div>'
ONLY = {name: False for name in ["enableYoudaoTranslate"]}


def test_named_translates_and_spells(data):
    box, effects = host()
    with web(lambda *_: (200, YOUDAO)) as (origin, seen), port("easyvariable", data, effects, origin) as app:
        session, view = app.open("named")
        assert items(view, "List.EmptyView")[0]["title"] == "Enter Text to Translate" and seen == []
        view = app.search(session, "用户名")
        assert titles(view) == ["user name", "username"] and row(view, "user name")["subtitle"] == "Youdao 1"
        assert seen[0][1:3] == ("www.youdao.com", "/m/result") and "word=%E7%94%A8" in seen[0][3]
        view = app.act(session, action(view, "Format Options", row(view, "user name")))
        assert titles(view) == ["userName", "UserName", "user_name", "user-name", "USER_NAME"]
        app.act(session, action(view, "Paste", row(view, "userName")))
        app.act(session, action(view, "Copy to Clipboard", row(view, "USER_NAME")))
        assert box["pasted"] == ["userName"] and box["clipboard"] == "USER_NAME"
        view = app.act(session, view["root"]["props"]["backActionId"])
        assert titles(view) == ["user name", "username"]
        view = app.search(session, "get API key")
        assert row(view, "get API key")["subtitle"] == "As typed"
        view = app.act(session, action(view, "Format Options", row(view, "get API key")))
        assert titles(view)[0] == "getAPIKey"


def test_named_recovers_after_failures(data):
    answers = [(500, "x"), (429, "x"), (200, "<html>"), (200, YOUDAO)]
    with web(lambda *_: answers.pop(0)) as (origin, _), port("easyvariable", data, {"host.settings.open": True}, origin) as app:
        session, view = app.open("named")
        view = app.search(session, "имя 👋")
        for _ in range(3):
            assert len(items(view)) == 1 and items(view)[0]["subtitle"] == "Youdao" and items(view)[0]["title"]
            view = app.act(session, action(view, "Translate Again"))
        assert titles(view) == ["user name", "username"]


def test_named_asks_every_chosen_service(data):
    def routes(method, name, path, query, headers, body):
        if name == "translate.google.com":
            return 302, "", {"Location": "https://www.google.com/sorry"}
        if name == "translate.googleapis.com":
            return 200, [[["user ", "x"], ["ID", "y"]], None]
        if name == "tmt.tencentcloudapi.com":
            return 200, {"Response": {"TargetText": "User ID"}}
        assert json.loads(body)["messages"][1]["content"] == "用户"
        if name == "open.bigmodel.cn":
            return 401, {"error": "secret-glm is wrong"}
        return 200, {"choices": [{"message": {"content": "\"user id.\"\n"}}]}

    chosen = {f"enable{name}Translate": True for name in ["Google", "OpenAI", "Deepseek", "GLM", "Tencent", "Raycast"]}
    chosen |= {"enableYoudaoTranslate": False, "openaiApiKey": "secret-openai", "glmApiKey": "secret-glm", "deepseekApiKey": "",
               "tencentSecretId": "my-id", "tencentSecretKey": "secret-tencent", "openaiBaseUrl": "http://llm.example/v1/",
               "openaiModel": "m1"}
    asked = []
    effects = {"host.ai.ask": lambda params: asked.append(params["prompt"]) or {"text": "account"}, "host.settings.open": True}
    with web(routes) as (origin, seen), port("easyvariable", data, effects, origin) as app:
        session, view = app.open("named", preferences=chosen)
        view = app.search(session, "用户")
        found = {item["title"]: item["subtitle"] for item in items(view)}
        assert found["user ID"] == "Google, Tencent" and found["user id"] == "OpenAI" and found["account"] == "Tezbar AI"
        errors = {item["subtitle"]: item["title"] for item in items(view) if item["id"].startswith("error-")}
        assert set(errors) == {"Deepseek", "GLM"} and "Deepseek API key" in errors["Deepseek"], errors
        assert "secret" not in json.dumps(view) and "用户" in asked[0]
        app.act(session, action(view, "Open Settings"))
        calls = {call[1]: (*call[:4], {name.lower(): value for name, value in call[4].items()}, call[5]) for call in seen}
        openai = calls["llm.example"]
        assert openai[2] == "/v1/chat/completions" and openai[4]["authorization"] == "Bearer secret-openai"
        assert json.loads(openai[5])["model"] == "m1"
        check_tencent(calls["tmt.tencentcloudapi.com"])


def test_named_asks_current_models(data):
    chosen = {"enableYoudaoTranslate": False, **{f"enable{name}Translate": True for name in ["OpenAI", "Deepseek", "GLM"]},
              **{f"{name}ApiKey": "secret-key" for name in ["openai", "deepseek", "glm"]}}

    def routes(method, name, path, query, headers, body):
        asked = json.loads(body)
        if asked["model"] == "gpt-99":
            return 404, {"error": {"code": "model_not_found", "message": "secret-key"}}
        sent[name] = asked
        return 200, {"choices": [{"message": {"content": f"from {name.split('.')[1]}"}}]}
    with web(routes) as (origin, _), port("easyvariable", data, origin=origin) as app:
        for saved in [{}, {"openaiModel": "gpt-3.5-turbo"}]:
            sent = {}
            session, _ = app.open("named", preferences=chosen | saved)
            view = app.search(session, "имя")
            assert {"from openai", "from deepseek", "from bigmodel"} <= set(titles(view)), titles(view)
            assert {name: body["model"] for name, body in sent.items()} == {
                "api.openai.com": "gpt-6-luna", "api.deepseek.com": "deepseek-flash", "open.bigmodel.cn": "glm-4.7-flash"}
            assert "temperature" not in sent["api.openai.com"] and "thinking" not in sent["api.openai.com"]
            assert sent["api.deepseek.com"]["thinking"] == sent["open.bigmodel.cn"]["thinking"] == {"type": "disabled"}
        session, _ = app.open("named", preferences=chosen | {"openaiModel": "gpt-99"})
        view = app.search(session, "имя")
        assert any('no model "gpt-99". Change "OpenAI Model"' in title for title in titles(view)), titles(view)
        assert "secret-key" not in json.dumps(view)


def check_tencent(call):
    """The signature as Tencent's documentation describes it."""
    headers, body = call[4], call[5]
    stamp = headers["x-tc-timestamp"]
    day = time.strftime("%Y-%m-%d", time.gmtime(int(stamp)))
    text = f"POST\n/\n\ncontent-type:{headers['content-type']}\nhost:tmt.tencentcloudapi.com\n\ncontent-type;host\n{sha256(body).hexdigest()}"
    text = f"TC3-HMAC-SHA256\n{stamp}\n{day}/tmt/tc3_request\n{sha256(text.encode()).hexdigest()}"
    key = b"TC3secret-tencent"
    for part in [day, "tmt", "tc3_request", text]:
        key = hmac.new(key, part.encode(), sha256).digest()
    assert headers["authorization"].endswith(f"Credential=my-id/{day}/tmt/tc3_request, SignedHeaders=content-type;host, Signature={key.hex()}")
    assert headers["x-tc-action"] == "TextTranslate" and json.loads(body)["Target"] == "en"


@contextmanager
def proxy():
    """An HTTP proxy that answers for every plain address and refuses tunnels."""
    seen = []

    class Handler(BaseHTTPRequestHandler):
        def do_POST(self):
            self.rfile.read(int(self.headers["Content-Length"]))
            seen.append(self.path)
            body = json.dumps({"choices": [{"message": {"content": "through proxy"}}]}).encode()
            self.send_response(200)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_CONNECT(self):
            seen.append(self.path)
            self.send_error(403)

        def log_message(self, *_):
            pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    Thread(target=server.serve_forever, daemon=True).start()
    try:
        yield f"http://127.0.0.1:{server.server_port}", seen
    finally:
        server.shutdown()
        server.server_close()


def test_named_goes_through_the_proxy(data):
    chosen = {"enableYoudaoTranslate": False, "enableOpenAITranslate": True, "enableGoogleTranslate": True, "openaiApiKey": "secret-key",
              "openaiBaseUrl": "http://llm.example/v1"}
    with proxy() as (address, seen), port("easyvariable", data) as app:
        session, _ = app.open("named", preferences={**chosen, "httpProxy": address})
        view = app.search(session, "прокси")
        assert "through proxy" in titles(view), titles(view)
        assert row(view, "through proxy")["subtitle"] == "OpenAI"
        assert "http://llm.example/v1/chat/completions" in seen and "translate.google.com:443" in seen, seen
        assert any(item["subtitle"] == "Google" and "proxy" in item["title"] for item in items(view))
        session, _ = app.open("named", preferences={**chosen, "httpProxy": "nonsense secret-proxy"})
        view = app.search(session, "прокси")
        assert all("not an address" in title for title in titles(view)) and "secret-" not in json.dumps(view)


def test_named_without_a_service_says_what_to_do(data):
    with port("easyvariable", data, {"host.settings.open": True}) as app:
        session, view = app.open("named", preferences=ONLY)
        assert items(view, "List.EmptyView")[0]["title"] == "No translation service is on"
        app.act(session, action(view, "Open Settings"))
        assert app.calls == [("host.settings.open", {"section": "extensions"})]
        view = app.search(session, "👋")
        assert titles(view) == []


# Better JSON

DOCUMENT = '{"user": {"имя": "Аня 👋", "big": 12345678901234567890}, "raw": "{\\"deep\\": [true, null]}", "a b": [1, 2]}'


def test_better_json_browses_searches_and_copies(data):
    box, effects = host(DOCUMENT)
    with port("better-json", data, effects) as app:
        session, view = app.open("better-json")
        assert titles(view) == ["Entire Document", "user", "raw", "a b"] and view["root"]["props"]["isShowingDetail"]
        assert '"deep": [' in items(view, "List.Item.Detail")[0]["markdown"]
        view = app.act(session, action(view, "Enter", row(view, "raw")))
        assert titles(view) == ["Current Object", "deep"] and view["root"]["props"]["navigationTitle"] == "$.raw"
        view = app.act(session, action(view, "Enter", row(view, "deep")))
        app.act(session, action(view, "Copy Path", row(view, "[1]")))
        assert box["clipboard"] == "$.raw.deep[1]"
        view = app.act(session, view["root"]["props"]["backActionId"])
        view = app.act(session, view["root"]["props"]["backActionId"])
        assert titles(view)[0] == "Entire Document"
        view = app.search(session, "USER number")
        assert titles(view) == ["big"] and row(view, "big")["subtitle"] == "$.user.big"
        app.act(session, action(view, "Copy Current Content", row(view, "big")))
        assert box["clipboard"] == "12345678901234567890"
        view = app.search(session, "аня")
        app.act(session, action(view, "Copy as Plain Text", row(view, "имя")))
        app.act(session, action(view, "Paste Current Content", row(view, "имя")))
        assert box["clipboard"] == "Аня 👋" and box["pasted"] == ['"Аня 👋"']
        view = app.search(session, "zzz")
        assert items(view, "List.EmptyView")[0]["title"] == "No Matching Fields"
        view = app.search(session, "")
        view = app.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value="array")
        assert titles(view) == ["deep", "a b"]
        view = app.act(session, action(view, "Restore Original Data Types"))
        app.act(session, action(view, "Copy Compact JSON", row(view, "Entire Document")))
        assert box["clipboard"] == json.dumps(json.loads(DOCUMENT), ensure_ascii=False, separators=(",", ":"))
        app.act(session, action(view, "Copy as JSON String", row(view, "a b")))
        assert box["clipboard"] == '"[1,2]"'
        app.act(session, action(view, "Copy Original Input"))
        assert box["clipboard"] == DOCUMENT
        view = app.act(session, action(view, "Show Detail Metadata"))
        assert "Children" in [label["title"] for label in items(view, "List.Item.Detail.Metadata.Label")]
        app.act(session, action(view, "Open Settings"))


def test_better_json_keeps_a_draft_and_explains_errors(data):
    box, effects = host('{"a": 1,}')
    with port("better-json", data, effects) as app:
        session, view = app.open("better-json")
        assert fields(view)["input"]["value"] == '{"a": 1,}' and "Line 1, column 9" in fields(view)["input"]["error"]
        changed = fields(view)["input"]["actionId"]
        app.act(session, changed, value='{"a": 1')
        session, view = app.open("better-json")
        assert fields(view)["input"]["value"] == '{"a": 1' and notes(view)["Source"] == "Restored Draft"
        view = app.act(session, action(view, "View JSON"), input="привет")
        assert "Line 1, column 1" in fields(view)["input"]["error"] and fields(view)["input"]["value"] == "привет"
        view = app.act(session, action(view, "View JSON"), input='{"a": 1}')
        assert titles(view) == ["Entire Document", "a"]
        view = app.act(session, action(view, "Edit Input"))
        assert fields(view)["input"]["value"] == '{"a": 1}'
        view = app.act(session, action(view, "Clear Input"))
        assert fields(view)["input"]["value"] == ""
        view = app.act(session, action(view, "Back to Document"))
        assert titles(view) == ["Entire Document", "a"]
        box["clipboard"] = "[5]"
        view = app.act(session, action(view, "Read Clipboard"))
        assert titles(view) == ["Entire Document", "[0]"]
        box["clipboard"] = " "
        app.act(session, action(view, "Read Clipboard"), error="The clipboard is empty")
        box["clipboard"] = "just words"
        _, view = app.open("better-json")
        assert fields(view)["input"]["value"] == "" and "error" not in fields(view)["input"]
        box["clipboard"] = None
        _, view = app.open("better-json")
        assert "could not read the clipboard" in fields(view)["input"]["error"]


def test_better_json_pages_through_long_lists(data):
    _, effects = host(json.dumps([{"n": n, "text": "\"\\\n" * 500} for n in range(700)]))
    with port("better-json", data, effects) as app:
        session, view = app.open("better-json")
        assert len(items(view)) == 101 and view["root"]["props"]["pagination"]["hasMore"]
        for count in [201, 302]:
            view = app.request("session.call", sessionId=session, operation="extension:load-more", payload={})
            assert len(items(view)) == count
        assert not view["root"]["props"]["pagination"]["hasMore"]
        view = app.act(session, action(view, "Show Next Items"))
        assert titles(view)[1:3] == ["Previous items", "[300]"]
        view = app.act(session, action(view, "Show Previous Items"))
        assert titles(view)[1] == "[0]"


# URL Designer

def test_create_prompt_edits_orders_and_copies(data):
    box, effects = host()
    with port("url-designer", data, effects) as app:
        session, view = app.open("create-prompt")
        assert items(view, "List.EmptyView")[0]["title"] == "No URLs yet"
        view = app.search(session, "blog/[id]")
        view = app.act(session, action(view, "Add URL"))
        assert titles(view) == ["/blog/[id]"]
        view = app.act(session, action(view, "New URL"))
        view = app.act(session, action(view, "Add URL"), pattern="/о-нас")
        view = app.act(session, action(view, "Add URL"), pattern="/о-нас")
        assert "already in the list" in fields(view)["pattern"]["error"]
        view = app.act(session, action(view, "Back to List"))
        assert titles(view) == ["/о-нас", "/blog/[id]"]
        view = app.act(session, action(view, "Move Down", row(view, "/о-нас")))
        view = app.act(session, action(view, "Edit URL", row(view, "/о-нас")))
        assert fields(view)["pattern"]["value"] == "/о-нас"
        view = app.act(session, action(view, "Save URL"), pattern="/about")
        app.act(session, action(view, "Copy Prompt"))
        assert box["clipboard"].startswith("/blog/[id]\n/about\n\n")
        view = app.act(session, action(view, "Remove URL", row(view, "/about")))
        _, view = app.open("create-prompt")
        assert titles(view) == ["/blog/[id]"], "The list is saved"


# Composerize

def test_docker_to_compose(data):
    box, effects = host()
    with port("composerize", data, effects) as app:
        session, view = app.open("docker-to-compose")
        view = app.act(session, action(view, "Convert"), command="docker ps")
        assert "no docker run command" in fields(view)["command"]["error"] and fields(view)["command"]["value"] == "docker ps"
        command = "docker run -d -p 80:80 -v данные:/x --name web nginx"
        view = app.act(session, action(view, "Convert"), command=command)
        assert "```yaml\nservices:\n  nginx:\n    image: nginx\n    container_name: web" in markdown(view)
        app.act(session, action(view, "Copy to Clipboard"))
        app.act(session, action(view, "Paste"))
        assert box["clipboard"].startswith("services:") and box["pasted"] == [box["clipboard"]]
        view = app.act(session, view["root"]["props"]["backActionId"])
        assert fields(view)["command"]["value"] == command
        for wrong in ["", "👋", "docker run", "docker run -e 'a", "x" * 300_000]:
            view = app.act(session, action(view, "Convert"), command=wrong)
            assert fields(view)["command"]["error"]


def test_compose_to_docker(data):
    box, effects = host()
    with port("composerize", data, effects) as app:
        session, view = app.open("compose-to-docker")
        view = app.act(session, action(view, "Convert"), command="services: [")
        assert "Invalid YAML" in fields(view)["command"]["error"]
        text = "services:\n  web:\n    image: nginx\n    ports: ['80:80']\n    secrets: [a_b]\n"
        view = app.act(session, action(view, "Convert"), command=text)
        assert "docker run --detach --name web --publish 80:80 nginx" in markdown(view) and "web: secrets" in markdown(view)
        app.act(session, action(view, "Copy to Clipboard"))
        assert box["clipboard"] == "docker run --detach --name web --publish 80:80 nginx"
        view = app.act(session, action(view, "Edit Input"))
        assert fields(view)["command"]["value"] == text


if __name__ == "__main__":
    run(globals())
