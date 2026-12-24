"""Drive the Easy Dictionary executable through the Tezbar 0.3.0-beta.24 JSONL protocol."""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Thread
from urllib.parse import parse_qs, urlsplit
from uuid import uuid4

COMMANDS = ["easydict", "manage-providers", "ocr", "ocr-language", "favorites"]


class SyntheticProviders(BaseHTTPRequestHandler):
    calls = []
    anki_actions = []

    def log_message(self, *_):
        pass

    def _send_json(self, code, payload):
        body = json.dumps(payload).encode("utf-8")
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def _send_html(self, code, html):
        body = html.encode("utf-8")
        self.send_response(code)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        parsed = urlsplit(self.path)
        qs = parse_qs(parsed.query)
        self.calls.append(("GET", parsed.path, qs))

        if parsed.path == "/youdao/jsonapi":
            q = qs.get("q", [""])[0]
            self._send_json(
                200,
                {
                    "input": q,
                    "le": "en",
                    "ec": {
                        "word": [
                            {
                                "usphone": "həˈloʊ",
                                "trs": [{"tr": [{"l": {"i": ["int. 你好；喂"]}}]}],
                                "wfs": [{"wf": {"name": "复数", "value": "hellos"}}],
                            }
                        ]
                    },
                    "web_trans": {
                        "web-translation": [
                            {"key": q, "trans": [{"value": "哈喽"}, {"value": "你好"}]}
                        ]
                    },
                },
            )
        elif parsed.path == "/linguee/search":
            self._send_html(
                200,
                '<div id="dictionary"><div class="exact"><a class="dictLink">hello</a>'
                '<a class="dictLink">你好</a><a class="dictLink">喂</a></div></div>',
            )
        elif parsed.path == "/bing/translator":
            self._send_html(
                200,
                '<html><div data-iid="translator.5028"></div>'
                '<script>var params_AbusePreventionHelper = [1710000000,"bingTok",3600000]; IG:"IG123";</script></html>',
            )
        elif parsed.path == "/google/translate_a/single":
            q = qs.get("q", [""])[0]
            tl = qs.get("tl", ["zh-CN"])[0]
            translated = f"谷歌译文({tl}): {q}"
            self._send_json(200, [[[translated, q]]])
        elif parsed.path == "/baidu/api/trans/vip/translate":
            q = qs.get("q", [""])[0]
            if q == "leak-baidu-err":
                self._send_json(200, {"error_code": "54001", "error_msg": "Invalid sign for test-baidu-secret"})
            else:
                self._send_json(200, {"trans_result": [{"src": q, "dst": f"百度译文: {q}"}]})
        elif parsed.path == "/ai/models":
            self._send_json(200, {"data": [{"id": "gpt-4.1-mini"}, {"id": "deepseek-chat"}]})
        else:
            self._send_json(404, {"error": f"unhandled GET {parsed.path}"})

    def do_POST(self):
        parsed = urlsplit(self.path)
        length = int(self.headers.get("Content-Length", "0"))
        raw = self.rfile.read(length).decode("utf-8", errors="replace")
        self.calls.append(("POST", parsed.path, raw))

        if parsed.path == "/bing/ttranslatev3":
            self._send_json(200, [{"translations": [{"text": "必应译文"}]}])
        elif parsed.path == "/deepl/v2/translate":
            auth = self.headers.get("Authorization", "")
            assert auth == "DeepL-Auth-Key test-deepl-key", auth
            self._send_json(200, {"translations": [{"text": "DeepL译文"}]})
        elif parsed.path == "/deeplx/jsonrpc":
            self._send_json(200, {"result": {"texts": [{"text": "DeepLX译文"}]}})
        elif parsed.path == "/ai/chat/completions":
            payload = json.loads(raw)
            user_msg = payload["messages"][-1]["content"]
            if "Analyze this" in user_msg:
                content = json.dumps(
                    {
                        "translation": "AI词典释义",
                        "entry": {
                            "headword": "hello",
                            "pronunciation": "/həˈloʊ/",
                            "senses": [
                                {
                                    "partOfSpeech": "interjection",
                                    "meanings": ["问候语；你好"],
                                    "examples": [{"sentence": "Hello there!", "translation": "你好啊！"}],
                                }
                            ],
                            "forms": [],
                        },
                    }
                )
            else:
                content = "AI翻译结果"
            self._send_json(200, {"choices": [{"message": {"content": content}}]})
        elif parsed.path == "/anki":
            req = json.loads(raw)
            action = req["action"]
            self.anki_actions.append(action)
            if action == "modelNames":
                self._send_json(200, {"result": ["Basic"], "error": None})
            elif action in ("createDeck", "createModel"):
                self._send_json(200, {"result": 1, "error": None})
            elif action == "addNotes":
                notes = req["params"]["notes"]
                self._send_json(200, {"result": [1001 + i for i in range(len(notes))], "error": None})
            else:
                self._send_json(200, {"result": None, "error": None})
        else:
            self._send_json(404, {"error": f"unhandled POST {parsed.path}"})


class LoopbackAiOrigin(BaseHTTPRequestHandler):
    """Independent synthetic loopback OpenAI-compatible server for two-origin tests."""

    def log_message(self, *_):
        pass

    def _send_json(self, code, payload):
        body = json.dumps(payload).encode("utf-8")
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        parsed = urlsplit(self.path)
        auth = self.headers.get("Authorization", "")
        self.server.records.append(("GET", parsed.path, auth, ""))
        if parsed.path == "/v1/models":
            models = list(self.server.models)
            if auth.startswith("Bearer "):
                token = auth[len("Bearer "):]
                models.extend([f"prefix-{token}-suffix", token])
            self._send_json(200, {"data": [{"id": m} for m in models]})
        else:
            self._send_json(404, {"error": {"message": f"unknown GET {parsed.path}"}})

    def do_POST(self):
        parsed = urlsplit(self.path)
        length = int(self.headers.get("Content-Length", "0"))
        raw = self.rfile.read(length).decode("utf-8", errors="replace")
        auth = self.headers.get("Authorization", "")
        self.server.records.append(("POST", parsed.path, auth, raw))
        if parsed.path == "/v1/chat/completions":
            payload = json.loads(raw)
            user_msg = payload["messages"][-1]["content"]
            if self.server.required_auth and auth != f"Bearer {self.server.required_auth}":
                self._send_json(401, {"error": {"message": "Unauthorized"}})
                return
            if self.server.echo_secret_on and self.server.echo_secret_on in user_msg:
                self._send_json(
                    200,
                    {"choices": [{"message": {"content": f"leaked {self.server.required_auth}"}}]},
                )
                return
            self._send_json(
                200,
                {"choices": [{"message": {"content": f"{self.server.label}: OK"}}]},
            )
        else:
            self._send_json(404, {"error": {"message": f"unknown POST {parsed.path}"}})


class Beta24FormState:
    """Exact mirror of beta.24 crates/tezbar-ui-model/src/extensions/forms.rs FormState::reconcile."""

    FIELD_KINDS = {
        "Form.TextField",
        "Form.PasswordField",
        "Form.TextArea",
        "Form.Dropdown",
        "Form.Checkbox",
        "Form.TagPicker",
        "Form.FilePicker",
        "Form.DatePicker",
    }

    def __init__(self):
        self.fields = {}
        self.values = {}

    def _visit(self, node, out):
        if not isinstance(node, dict):
            return
        if node.get("type") in self.FIELD_KINDS:
            out.append(node)
        for child in node.get("children", []):
            self._visit(child, out)

    def reconcile(self, root):
        nodes = []
        self._visit(root, nodes)
        next_fields = {}
        next_values = {}
        for index, n in enumerate(nodes):
            kind = n["type"]
            props = n.get("props", {})
            raw_id = props.get("id")
            fid = raw_id if isinstance(raw_id, str) and raw_id.strip() else f"{kind}:{index}"
            has_server_value = "value" in props
            server_value = props.get("value") if has_server_value else None
            callback = props.get("actionId")
            prev = self.fields.get(fid)
            if prev is not None and prev["kind"] != kind:
                prev = None
            keep = prev is not None and (
                (not has_server_value)
                or (callback is None and prev["has_server_value"] and prev["server_value"] == server_value)
            )
            if keep:
                val = self.values.get(fid)
            elif has_server_value:
                val = server_value
            elif "defaultValue" in props:
                val = props["defaultValue"]
            elif kind == "Form.Checkbox":
                val = False
            elif kind in ("Form.FilePicker", "Form.TagPicker"):
                val = []
            else:
                val = ""
            next_values[fid] = val
            next_fields[fid] = {
                "kind": kind,
                "has_server_value": has_server_value,
                "server_value": server_value,
                "callback": callback,
            }
        self.fields = next_fields
        self.values = next_values

    def change(self, fid, value):
        assert fid in self.fields, f"unknown field {fid}"
        self.values[fid] = value
        return self.fields[fid]["callback"]


def verify_beta24_reconciliation_model():
    """Confirm Beta24FormState exhibits the exact beta.24 no-callback identical-ID retention bug."""
    sim = Beta24FormState()
    same_id = {
        "type": "Form",
        "children": [
            {"type": "Form.PasswordField", "props": {"id": "apiKey", "value": "", "defaultValue": ""}}
        ],
    }
    sim.reconcile(same_id)
    sim.change("apiKey", "typed-for-origin-a")
    sim.reconcile(same_id)
    assert sim.values["apiKey"] == "typed-for-origin-a", sim.values


FORBIDDEN_SECRETS = (
    "test-openai-key",
    "legacy-key",
    "secret-origin-1",
    "secret-origin-2",
    "temp-draft-secret",
    "old-plaintext-secret",
    "test-baidu-secret",
    "sk-explicit-reentry",
)


def start_session(binary, folder, platform, fixture_origin=None, extra_env=None):
    env = dict(os.environ)
    env.pop("TEZBAR_EASYDICT_FIXTURE", None)
    env.pop("TEZBAR_EASYDICT_TEST_KEYCHAIN", None)
    env.pop("TEZBAR_EASYDICT_TEST_KEYCHAIN_PW", None)
    if fixture_origin:
        env["TEZBAR_EASYDICT_FIXTURE"] = fixture_origin
    if extra_env:
        env.update(extra_env)

    info = json.loads(subprocess.check_output([str(binary), "--protocol-info"], env=env))
    assert info["id"] == "com.tezbar.native.easydict", info
    assert info["commands"] == COMMANDS, info

    proc = subprocess.Popen([str(binary)], stdin=subprocess.PIPE, stdout=subprocess.PIPE, env=env)

    def read_frame():
        line = proc.stdout.readline()
        assert line, "unexpected EOF from extension stdout"
        text = line.decode("utf-8", errors="replace")
        for secret in FORBIDDEN_SECRETS:
            assert secret not in text, f"secret {secret!r} leaked in extension frame: {text}"
        return json.loads(text)

    def send_frame(obj):
        proc.stdin.write((json.dumps(obj) + "\n").encode("utf-8"))
        proc.stdin.flush()

    def request(method, params, host_handler=None, expect_error=None):
        req_id = f"h:{uuid4()}"
        send_frame({"type": "request", "id": req_id, "method": method, "params": params})
        while True:
            frame = read_frame()
            if frame.get("type") == "request":
                assert host_handler is not None, f"unexpected host reverse RPC: {frame}"
                res = host_handler(frame["method"], frame["params"])
                reply = {"type": "response", "id": frame["id"]}
                if isinstance(res, dict) and "__fixtureError" in res:
                    reply["error"] = {"code": "fixture_error", "message": res["__fixtureError"]}
                else:
                    reply["result"] = res
                send_frame(reply)
                continue
            assert frame.get("id") == req_id, frame
            if expect_error:
                assert expect_error in frame["error"]["message"], frame
                return None
            assert "error" not in frame, frame
            return frame["result"]

    hello = read_frame()
    assert hello["type"] == "hello" and hello["protocol"] == 1
    assert hello["id"] == "com.tezbar.native.easydict", hello

    init = request(
        "initialize",
        {
            "protocol": 1,
            "extensionId": "com.tezbar.native.easydict",
            "platform": platform,
            "dataDir": folder,
            "tempDir": folder,
            "packageDir": folder,
            "grantedCapabilities": [
                "selection.read",
                "clipboard.write",
                "clipboard.pasteText",
                "shell.open",
                "ai.ask",
                "dialog.confirm",
            ],
        },
    )
    assert init["ready"] is True, init
    return proc, request


def find_action(view, title):
    for a in view.get("actions", []):
        if a["title"] == title:
            return a["id"]
    raise AssertionError(f"Action {title!r} not found in {[a['title'] for a in view.get('actions', [])]}")


def items_in_view(view):
    out = []
    for child in view["root"].get("children", []):
        if child["type"] == "List.Section":
            out.extend(child.get("children", []))
        elif child["type"] == "List.Item":
            out.append(child)
    return out


def host_platform():
    return "aarch64-apple-darwin" if sys.platform == "darwin" else "x86_64-pc-windows-msvc"


def setup_test_keychain(folder):
    if sys.platform != "darwin":
        return {}
    kc_path = str(Path(folder) / "easydict-test.keychain-db")
    pw = "easydict-test-pw"
    subprocess.run(["security", "create-keychain", "-p", pw, kc_path], check=True)
    subprocess.run(["security", "unlock-keychain", "-p", pw, kc_path], check=True)
    return {
        "TEZBAR_EASYDICT_TEST_KEYCHAIN": kc_path,
        "TEZBAR_EASYDICT_TEST_KEYCHAIN_PW": pw,
    }


def run_fixture_suite(binary):
    with ThreadingHTTPServer(("127.0.0.1", 0), SyntheticProviders) as srv:
        worker = Thread(target=srv.serve_forever, daemon=True)
        worker.start()
        origin = f"http://127.0.0.1:{srv.server_port}/"
        try:
            with TemporaryDirectory() as folder:
                extra_env = setup_test_keychain(folder)
                proc, request = start_session(binary, folder, host_platform(), origin, extra_env)
                try:
                    # 1. Language conflict check
                    conflict = request(
                        "session.open",
                        {
                            "sessionId": "s-conflict",
                            "commandName": "easydict",
                            "preferences": {"language1": "en", "language2": "en"},
                        },
                    )
                    assert conflict["root"]["children"][0]["props"]["title"] == "Preferred Languages Conflict"
                    request("session.dispose", {"sessionId": "s-conflict"})

                    # 2. Search Word with selected text, multiple providers, cache, clipboard, favorite + Anki
                    prefs = {
                        "language1": "zh-CHS",
                        "language2": "en",
                        "enableAutomaticQuerySelectedText": True,
                        "enableSelectTargetLanguage": True,
                        "queryCacheMode": "words",
                        "enableYoudaoDictionary": True,
                        "enableLingueeDictionary": True,
                        "enableBingTranslate": True,
                        "enableGoogleTranslate": True,
                        "enableDeepLTranslate": True,
                        "deepLAuthKey": "test-deepl-key",
                        "enableDeepLXTranslate": True,
                        "enableBaiduTranslate": True,
                        "baiduAppId": "test-appid",
                        "baiduAppSecret": "test-secret",
                        "enableAutomaticAddFavoriteToAnki": True,
                        "ankiConnectUrl": origin + "anki",
                        "ankiDeckName": "TestDeck",
                    }

                    host_effects = []

                    def host_handler(method, params):
                        host_effects.append((method, params))
                        if method == "host.selection.read":
                            return {"text": "hello"}
                        if method in ("host.clipboard.write", "host.shell.open"):
                            return True
                        if method == "host.clipboard.pasteText":
                            return {"ok": True}
                        if method == "host.dialog.confirm":
                            return {"response": 1}
                        if method == "host.ai.ask":
                            return "TezbarHostAI译文"
                        raise AssertionError(f"Unhandled host call: {method}")

                    view = request(
                        "session.open",
                        {"sessionId": "s-search", "commandName": "easydict", "preferences": prefs},
                        host_handler,
                    )
                    assert ("host.selection.read", {"kind": "text"}) in host_effects
                    rows = items_in_view(view)
                    labels = [r["props"]["subtitle"] for r in rows]
                    assert "Youdao Dictionary" in labels, labels
                    assert "Linguee Dictionary" in labels, labels
                    assert "Bing Translate" in labels, labels
                    assert "Google Translate" in labels, labels
                    assert "DeepL Translate" in labels, labels
                    assert "Baidu Translate" in labels, labels

                    # Copy, Paste, Open in Browser on Google item
                    google_row = next(r for r in rows if r["props"]["subtitle"] == "Google Translate")
                    copy_id = next(
                        a["id"]
                        for a in view["actions"]
                        if a["title"] == "Copy Translation" and a["id"] in google_row["props"]["actionIds"]
                    )
                    request(
                        "session.call",
                        {"sessionId": "s-search", "operation": "extension:invoke-action", "payload": {"actionId": copy_id}},
                        host_handler,
                    )
                    assert any(m == "host.clipboard.write" and "谷歌译文" in p["text"] for m, p in host_effects)

                    open_id = next(
                        a["id"]
                        for a in view["actions"]
                        if a["title"] == "Open in Browser" and a["id"] in google_row["props"]["actionIds"]
                    )
                    request(
                        "session.call",
                        {"sessionId": "s-search", "operation": "extension:invoke-action", "payload": {"actionId": open_id}},
                        host_handler,
                    )
                    assert any(m == "host.shell.open" and "translate.google.com" in p["target"] for m, p in host_effects)

                    # Toggle Favorite -> triggers AnkiConnect addNotes
                    fav_id = find_action(view, "Add to Favorites")
                    view = request(
                        "session.call",
                        {"sessionId": "s-search", "operation": "extension:invoke-action", "payload": {"actionId": fav_id}},
                    )
                    assert "addNotes" in SyntheticProviders.anki_actions, SyntheticProviders.anki_actions
                    assert "Anki (TestDeck): added 1" in view["root"]["props"]["searchBarPlaceholder"], view["root"]["props"]

                    # Target language dropdown -> Japanese
                    acc_id = view["root"]["props"]["searchBarAccessory"]["props"]["actionId"]
                    view_ja = request(
                        "session.call",
                        {
                            "sessionId": "s-search",
                            "operation": "extension:invoke-action",
                            "payload": {"actionId": acc_id, "formValues": {"value": "ja"}},
                        },
                    )
                    ja_rows = items_in_view(view_ja)
                    assert any("谷歌译文(ja)" in r["props"]["title"] for r in ja_rows), ja_rows

                    # Cache hit check for "hello"
                    calls_before = len(SyntheticProviders.calls)
                    view_cached = request(
                        "session.call",
                        {
                            "sessionId": "s-search",
                            "operation": "extension:invoke-action",
                            "payload": {"actionId": view_ja["root"]["props"]["searchBarAccessory"]["props"]["actionId"], "formValues": {"value": "zh-CHS"}},
                        },
                    )
                    assert len(SyntheticProviders.calls) == calls_before, "expected query cache hit for hello"

                    # Clear cache
                    clear_id = find_action(view_cached, "Clear Query Cache")
                    request(
                        "session.call",
                        {"sessionId": "s-search", "operation": "extension:invoke-action", "payload": {"actionId": clear_id}},
                    )
                    request("session.dispose", {"sessionId": "s-search"})

                    # 3. Favorites command: browse offline, filter, remove, clear
                    fav_view = request(
                        "session.open",
                        {"sessionId": "s-fav", "commandName": "favorites", "preferences": prefs},
                    )
                    fav_rows = items_in_view(fav_view)
                    assert len(fav_rows) == 1 and fav_rows[0]["props"]["title"] == "hello", fav_rows

                    clear_favs = find_action(fav_view, "Clear All Favorites")
                    def dialog_reply(reply):
                        def answer(method, params):
                            assert method == "host.dialog.confirm"
                            assert params["buttons"] == ["Cancel", "Clear All"]
                            assert params["cancelId"] == params["defaultId"] == 0
                            return reply
                        return answer

                    deletion = {"sessionId": "s-fav", "operation": "extension:invoke-action", "payload": {"actionId": clear_favs}}
                    request("session.call", deletion, dialog_reply({"__fixtureError": "unavailable"}),
                            expect_error="Could not show the confirmation dialog")
                    kept = request("session.call", deletion, dialog_reply({"response": 0}))
                    assert len(items_in_view(kept)) == 1
                    deletion["payload"]["actionId"] = find_action(kept, "Clear All Favorites")
                    fav_view = request(
                        "session.call",
                        deletion,
                        dialog_reply({"response": 1}),
                    )
                    assert fav_view["root"]["children"][0]["type"] == "List.EmptyView"
                    request("session.dispose", {"sessionId": "s-fav"})

                    # 4. Manage Providers: two-step add OpenAI-compatible AI (dictionary mode), edit, legacy import, Tezbar AI
                    mp_view = request(
                        "session.open",
                        {
                            "sessionId": "s-mp",
                            "commandName": "manage-providers",
                            "preferences": {"openAIAPIKey": "legacy-key"},
                        },
                    )
                    assert any("Import Legacy OpenAI Settings" == a["title"] for a in mp_view["actions"])
                    add_ai = find_action(mp_view, "Add OpenAI-Compatible Provider")
                    step1_view = request(
                        "session.call",
                        {"sessionId": "s-mp", "operation": "extension:invoke-action", "payload": {"actionId": add_ai}},
                    )
                    assert step1_view["root"]["type"] == "Form"
                    assert not any(
                        n["type"] == "Form.PasswordField" for n in step1_view["root"]["children"]
                    ), "Step 1 must not render PasswordField"

                    cont_id = find_action(step1_view, "Continue to Credentials & Model")
                    step2_view = request(
                        "session.call",
                        {
                            "sessionId": "s-mp",
                            "operation": "extension:invoke-action",
                            "payload": {
                                "actionId": cont_id,
                                "formValues": {
                                    "name": "My AI Dict",
                                    "endpoint": "https://api.openai.com/v1",
                                    "website": "",
                                },
                            },
                        },
                    )
                    pw_node = next(n for n in step2_view["root"]["children"] if n["type"] == "Form.PasswordField")
                    pw_id = pw_node["props"]["id"]
                    assert pw_node["props"]["defaultValue"] == "" and pw_node["props"]["value"] == ""

                    discover_id = find_action(step2_view, "Discover Models")
                    step2_view = request(
                        "session.call",
                        {
                            "sessionId": "s-mp",
                            "operation": "extension:invoke-action",
                            "payload": {
                                "actionId": discover_id,
                                "formValues": {
                                    pw_id: "test-openai-key",
                                    "model": "gpt-4.1-mini",
                                },
                            },
                        },
                    )
                    assert "gpt-4.1-mini" in step2_view["root"]["children"][0]["props"]["text"]

                    save_test = find_action(step2_view, "Test & Save Provider")
                    mp_view = request(
                        "session.call",
                        {
                            "sessionId": "s-mp",
                            "operation": "extension:invoke-action",
                            "payload": {
                                "actionId": save_test,
                                "formValues": {
                                    pw_id: "test-openai-key",
                                    "model": "gpt-4.1-mini",
                                    "wordResultMode": "dictionary",
                                    "jsonOutputMode": "json-object",
                                    "tokenLimitMode": "max-tokens",
                                },
                            },
                        },
                    )
                    mp_rows = items_in_view(mp_view)
                    assert any(r["props"]["title"] == "My AI Dict" for r in mp_rows), mp_rows

                    # Verify raw apiKey is not persisted in actual SDK storage <data>/easydict/storage.json
                    store_path = Path(folder) / "easydict" / "storage.json"
                    assert store_path.is_file(), f"Missing SDK storage file at {store_path}"
                    store_text = store_path.read_text(encoding="utf-8")
                    assert "test-openai-key" not in store_text, "raw apiKey persisted in storage.json"
                    assert '"apiKey"' not in store_text, "apiKey field persisted in storage.json"

                    # Edit saved provider: Step 1 -> Step 2 checks origin binding & same-origin retention
                    my_ai_row = next(r for r in mp_rows if r["props"]["title"] == "My AI Dict")
                    edit_id = next(
                        a["id"]
                        for a in mp_view["actions"]
                        if a["title"] == "Edit Provider" and a["id"] in my_ai_row["props"]["actionIds"]
                    )
                    edit_step1 = request(
                        "session.call",
                        {"sessionId": "s-mp", "operation": "extension:invoke-action", "payload": {"actionId": edit_id}},
                    )
                    assert not any(n["type"] == "Form.PasswordField" for n in edit_step1["root"]["children"])

                    # Invalid URL in Step 1 must reject without calling synthetic server
                    calls_before_invalid = len(SyntheticProviders.calls)
                    request(
                        "session.call",
                        {
                            "sessionId": "s-mp",
                            "operation": "extension:invoke-action",
                            "payload": {
                                "actionId": find_action(edit_step1, "Continue to Credentials & Model"),
                                "formValues": {
                                    "name": "My AI Dict",
                                    "endpoint": "https://api.openai.com/v1?leak=1",
                                    "website": "",
                                },
                            },
                        },
                        expect_error="query string or fragment",
                    )
                    assert len(SyntheticProviders.calls) == calls_before_invalid

                    # Finalize same origin -> Step 2 rotates field ID and keeps stored key for same origin
                    edit_step2 = request(
                        "session.call",
                        {
                            "sessionId": "s-mp",
                            "operation": "extension:invoke-action",
                            "payload": {
                                "actionId": find_action(edit_step1, "Continue to Credentials & Model"),
                                "formValues": {
                                    "name": "My AI Dict",
                                    "endpoint": "https://api.openai.com/v1",
                                    "website": "",
                                },
                            },
                        },
                    )
                    edit_pw_node = next(n for n in edit_step2["root"]["children"] if n["type"] == "Form.PasswordField")
                    edit_pw_id = edit_pw_node["props"]["id"]
                    assert edit_pw_id != pw_id
                    assert edit_pw_node["props"]["defaultValue"] == "" and edit_pw_node["props"]["value"] == ""

                    # Tampering endpoint in Step 2 must refuse tests/discovery/writes without calling server
                    calls_before_origin = len(SyntheticProviders.calls)
                    for action_name in ("Test Provider", "Discover Models", "Save Without Testing", "Test & Save Provider"):
                        request(
                            "session.call",
                            {
                                "sessionId": "s-mp",
                                "operation": "extension:invoke-action",
                                "payload": {
                                    "actionId": find_action(edit_step2, action_name),
                                    "formValues": {
                                        "endpoint": "https://other-origin.example/v1",
                                        edit_pw_id: "",
                                        "model": "gpt-4.1-mini",
                                    },
                                },
                            },
                            expect_error="Endpoint origin changed",
                        )
                    assert len(SyntheticProviders.calls) == calls_before_origin

                    # Same-origin save without re-entering apiKey succeeds and keeps key
                    mp_view = request(
                        "session.call",
                        {
                            "sessionId": "s-mp",
                            "operation": "extension:invoke-action",
                            "payload": {
                                "actionId": find_action(edit_step2, "Test & Save Provider"),
                                "formValues": {
                                    edit_pw_id: "",
                                    "model": "gpt-4.1-mini",
                                    "wordResultMode": "dictionary",
                                    "jsonOutputMode": "json-object",
                                    "tokenLimitMode": "max-tokens",
                                },
                            },
                        },
                    )
                    assert any(r["props"]["title"] == "My AI Dict" for r in items_in_view(mp_view))

                    # Legacy import must not leak key and origin change on Step 1 drops legacy key
                    import_legacy = find_action(mp_view, "Import Legacy OpenAI Settings")
                    legacy_step1 = request(
                        "session.call",
                        {
                            "sessionId": "s-mp",
                            "operation": "extension:invoke-action",
                            "payload": {
                                "actionId": import_legacy,
                                "preferences": {"openAIAPIKey": "legacy-key"},
                            },
                        },
                    )
                    legacy_step2 = request(
                        "session.call",
                        {
                            "sessionId": "s-mp",
                            "operation": "extension:invoke-action",
                            "payload": {
                                "actionId": find_action(legacy_step1, "Continue to Credentials & Model"),
                                "formValues": {
                                    "name": "Legacy Hijack",
                                    "endpoint": "https://hijack.example/v1",
                                    "website": "",
                                },
                                "preferences": {"openAIAPIKey": "legacy-key"},
                            },
                        },
                    )
                    legacy_pw = next(n for n in legacy_step2["root"]["children"] if n["type"] == "Form.PasswordField")
                    legacy_pw_id = legacy_pw["props"]["id"]
                    assert legacy_pw["props"]["defaultValue"] == "" and legacy_pw["props"]["value"] == ""
                    calls_before_legacy = len(SyntheticProviders.calls)
                    request(
                        "session.call",
                        {
                            "sessionId": "s-mp",
                            "operation": "extension:invoke-action",
                            "payload": {
                                "actionId": find_action(legacy_step2, "Save Without Testing"),
                                "formValues": {
                                    legacy_pw_id: "",
                                    "model": "gpt-5.4-mini",
                                },
                                "preferences": {"openAIAPIKey": "legacy-key"},
                            },
                        },
                        expect_error="Endpoint origin changed",
                    )
                    assert len(SyntheticProviders.calls) == calls_before_legacy
                    mp_view = request(
                        "session.call",
                        {
                            "sessionId": "s-mp",
                            "operation": "extension:invoke-action",
                            "payload": {"actionId": find_action(legacy_step2, "Back to Providers")},
                        },
                    )

                    # Add Tezbar Host AI provider
                    add_host_ai = find_action(mp_view, "Add Tezbar Host AI Provider")
                    host_form = request(
                        "session.call",
                        {"sessionId": "s-mp", "operation": "extension:invoke-action", "payload": {"actionId": add_host_ai}},
                    )
                    save_host_ai = find_action(host_form, "Test & Save Provider")
                    mp_view = request(
                        "session.call",
                        {
                            "sessionId": "s-mp",
                            "operation": "extension:invoke-action",
                            "payload": {
                                "actionId": save_host_ai,
                                "formValues": {"name": "Host AI", "wordResultMode": "translation"},
                            },
                        },
                        host_handler,
                    )
                    assert any(r["props"]["title"] == "Host AI" for r in items_in_view(mp_view))
                    request("session.dispose", {"sessionId": "s-mp"})

                    # Run Search Word with saved AI Dictionary + Host AI providers
                    ai_search = request(
                        "session.open",
                        {
                            "sessionId": "s-ai-search",
                            "commandName": "easydict",
                            "argumentValues": {"queryText": "hello"},
                            "preferences": {
                                "language1": "zh-CHS",
                                "language2": "en",
                                "enableYoudaoDictionary": False,
                                "enableLingueeDictionary": False,
                                "enableBingTranslate": False,
                                "enableDeepLXTranslate": False,
                            },
                        },
                        host_handler,
                    )
                    ai_rows = items_in_view(ai_search)
                    assert any(r["props"]["subtitle"] == "My AI Dict" and "AI词典释义" in r["props"]["title"] for r in ai_rows), ai_rows
                    assert any(r["props"]["subtitle"] == "Host AI" and "TezbarHostAI译文" in r["props"]["title"] for r in ai_rows), ai_rows
                    request("session.dispose", {"sessionId": "s-ai-search"})

                    # Result-cache leakage check:
                    # 1) Populate cache for "hello" with Google + Bing enabled and AI disabled/enabled
                    cache_seed = request(
                        "session.open",
                        {
                            "sessionId": "s-cache-leak",
                            "commandName": "easydict",
                            "argumentValues": {"queryText": "hello"},
                            "preferences": {
                                "language1": "zh-CHS",
                                "language2": "en",
                                "queryCacheMode": "words",
                                "enableYoudaoDictionary": False,
                                "enableLingueeDictionary": False,
                                "enableBingTranslate": True,
                                "enableGoogleTranslate": True,
                                "enableDeepLXTranslate": False,
                            },
                        },
                        host_handler,
                    )
                    seed_labels = [r["props"]["subtitle"] for r in items_in_view(cache_seed)]
                    assert "Bing Translate" in seed_labels and "Google Translate" in seed_labels, seed_labels

                    request("session.dispose", {"sessionId": "s-cache-leak"})

                    # 2) Reopen with Google Translate disabled, Bing enabled, and search "hello" again with cache enabled:
                    #    - Disabled Google Translate MUST NOT appear from cache
                    #    - Bing Translate MUST hit cache (0 new Bing HTTP calls)
                    #    - Enabled AI providers (My AI Dict + Host AI) MUST still run and appear
                    calls_snapshot = list(SyntheticProviders.calls)
                    cache_filtered = request(
                        "session.open",
                        {
                            "sessionId": "s-cache-leak-2",
                            "commandName": "easydict",
                            "argumentValues": {"queryText": "hello"},
                            "preferences": {
                                "language1": "zh-CHS",
                                "language2": "en",
                                "queryCacheMode": "words",
                                "enableYoudaoDictionary": False,
                                "enableLingueeDictionary": False,
                                "enableBingTranslate": True,
                                "enableGoogleTranslate": False,
                                "enableDeepLXTranslate": False,
                            },
                        },
                        host_handler,
                    )
                    new_calls = SyntheticProviders.calls[len(calls_snapshot):]
                    assert not any(p.startswith("/bing/") or p.startswith("/google/") for _, p, _ in new_calls), new_calls
                    assert any(p == "/ai/chat/completions" for _, p, _ in new_calls), new_calls
                    filtered_labels = [r["props"]["subtitle"] for r in items_in_view(cache_filtered)]
                    assert "Bing Translate" in filtered_labels, filtered_labels
                    assert "Google Translate" not in filtered_labels, filtered_labels
                    assert "My AI Dict" in filtered_labels, filtered_labels
                    assert "Host AI" in filtered_labels, filtered_labels
                    request("session.dispose", {"sessionId": "s-cache-leak-2"})

                    # 5. OCR & OCR Language
                    ocr_res = request("session.open", {"sessionId": "s-ocr", "commandName": "ocr", "preferences": {}})
                    assert ocr_res["mode"] == "no-view" and "OCR Translate" in ocr_res["message"]
                    assert "cross-command launch" not in ocr_res["message"]
                    request("session.dispose", {"sessionId": "s-ocr"})

                    ocr_lang_view = request("session.open", {"sessionId": "s-ocr-lang", "commandName": "ocr-language", "preferences": {}})
                    if host_platform().startswith("x86_64-pc-windows"):
                        ja_item = next(r for r in items_in_view(ocr_lang_view) if r["props"]["subtitle"] == "ja-JP")
                        ocr_lang_view = request(
                            "session.call",
                            {"sessionId": "s-ocr-lang", "operation": "extension:invoke-action", "payload": {"actionId": ja_item["props"]["actionIds"][0]}},
                        )
                        ja_item_after = next(r for r in items_in_view(ocr_lang_view) if r["props"]["subtitle"] == "ja-JP")
                        assert ja_item_after["props"]["accessories"] == [{"tag": "Selected"}]
                    else:
                        assert ocr_lang_view["root"]["children"][0]["props"]["title"] == "Windows Only"
                    request("session.dispose", {"sessionId": "s-ocr-lang"})

                    # 6. Baidu error detail secret filtering
                    baidu_err = request(
                        "session.open",
                        {
                            "sessionId": "s-baidu-err",
                            "commandName": "easydict",
                            "argumentValues": {"queryText": "leak-baidu-err"},
                            "preferences": {
                                "language1": "zh-CHS",
                                "language2": "en",
                                "enableYoudaoDictionary": False,
                                "enableLingueeDictionary": False,
                                "enableBingTranslate": False,
                                "enableDeepLXTranslate": False,
                                "enableBaiduTranslate": True,
                                "baiduAppId": "test-appid",
                                "baiduAppSecret": "test-baidu-secret",
                            },
                        },
                        host_handler,
                    )
                    baidu_rows = items_in_view(baidu_err)
                    assert any(
                        r["props"]["subtitle"] == "Baidu Translate" and "[REDACTED]" in r["props"]["title"]
                        for r in baidu_rows
                    ), baidu_rows
                    request("session.dispose", {"sessionId": "s-baidu-err"})

                    request("shutdown", {})
                    assert proc.wait(timeout=10) == 0
                finally:
                    if proc.poll() is None:
                        proc.kill()

                if not host_platform().startswith("x86_64-pc-windows"):
                    w_proc, w_request = start_session(binary, folder, "x86_64-pc-windows-msvc", origin, extra_env)
                    try:
                        ocr_lang_view = w_request("session.open", {"sessionId": "s-ocr-lang-win", "commandName": "ocr-language", "preferences": {}})
                        ja_item = next(r for r in items_in_view(ocr_lang_view) if r["props"]["subtitle"] == "ja-JP")
                        ocr_lang_view = w_request(
                            "session.call",
                            {"sessionId": "s-ocr-lang-win", "operation": "extension:invoke-action", "payload": {"actionId": ja_item["props"]["actionIds"][0]}},
                        )
                        ja_item_after = next(r for r in items_in_view(ocr_lang_view) if r["props"]["subtitle"] == "ja-JP")
                        assert ja_item_after["props"]["accessories"] == [{"tag": "Selected"}]
                        w_request("session.dispose", {"sessionId": "s-ocr-lang-win"})
                        w_request("shutdown", {})
                        assert w_proc.wait(timeout=10) == 0
                    finally:
                        if w_proc.poll() is None:
                            w_proc.kill()
        finally:
            srv.shutdown()
            worker.join(timeout=5)
    run_security_regression_suite(binary)
    print("Easy Dictionary fixture JSONL protocol tests passed")


def run_security_regression_suite(binary):
    """Test exact beta.24 reconciliation, two synthetic loopback origins, and <data>/easydict/storage.json."""
    verify_beta24_reconciliation_model()

    srv1 = ThreadingHTTPServer(("127.0.0.1", 0), LoopbackAiOrigin)
    srv1.records = []
    srv1.models = ["origin1-model"]
    srv1.required_auth = "secret-origin-1"
    srv1.echo_secret_on = None
    srv1.label = "OriginOne"

    srv2 = ThreadingHTTPServer(("127.0.0.1", 0), LoopbackAiOrigin)
    srv2.records = []
    srv2.models = ["gpt-4.1-mini"]
    srv2.required_auth = "secret-origin-2"
    srv2.echo_secret_on = "echo-secret"
    srv2.label = "OriginTwo"

    t1 = Thread(target=srv1.serve_forever, daemon=True)
    t2 = Thread(target=srv2.serve_forever, daemon=True)
    t1.start()
    t2.start()
    origin1_base = f"http://127.0.0.1:{srv1.server_port}/v1"
    origin2_base = f"http://127.0.0.1:{srv2.server_port}/v1"

    try:
        # Part A: Beta.24 FormState reconciliation + two synthetic loopback origins + /models & completion filtering
        with TemporaryDirectory() as folder:
            extra_env = setup_test_keychain(folder)
            proc, request = start_session(binary, folder, host_platform(), None, extra_env)
            try:
                host_form = Beta24FormState()
                mp_view = request(
                    "session.open",
                    {"sessionId": "s-sec", "commandName": "manage-providers", "preferences": {}},
                )
                step1 = request(
                    "session.call",
                    {
                        "sessionId": "s-sec",
                        "operation": "extension:invoke-action",
                        "payload": {"actionId": find_action(mp_view, "Add OpenAI-Compatible Provider")},
                    },
                )
                host_form.reconcile(step1["root"])
                assert not any(
                    v["kind"] == "Form.PasswordField" for v in host_form.fields.values()
                ), "Step 1 must not mount PasswordField"

                # Finalize Origin 1 and type secret-origin-1
                step2_o1 = request(
                    "session.call",
                    {
                        "sessionId": "s-sec",
                        "operation": "extension:invoke-action",
                        "payload": {
                            "actionId": find_action(step1, "Continue to Credentials & Model"),
                            "formValues": {"name": "TwoOriginTest", "endpoint": origin1_base, "website": ""},
                        },
                    },
                )
                host_form.reconcile(step2_o1["root"])
                pw_1 = next(fid for fid, meta in host_form.fields.items() if meta["kind"] == "Form.PasswordField")
                assert host_form.values[pw_1] == ""
                host_form.change(pw_1, "secret-origin-1")

                # Click Change Endpoint -> Step 1 drops pw_1 from Beta24FormState
                back_step1 = request(
                    "session.call",
                    {
                        "sessionId": "s-sec",
                        "operation": "extension:invoke-action",
                        "payload": {"actionId": find_action(step2_o1, "Change Endpoint")},
                    },
                )
                host_form.reconcile(back_step1["root"])
                assert pw_1 not in host_form.values

                # Switch preset to deepseek, then finalize Origin 2
                preset_cb = host_form.change("preset", "deepseek")
                after_preset = request(
                    "session.call",
                    {
                        "sessionId": "s-sec",
                        "operation": "extension:invoke-action",
                        "payload": {"actionId": preset_cb, "formValues": {"value": "deepseek"}},
                    },
                )
                host_form.reconcile(after_preset["root"])
                step2_o2 = request(
                    "session.call",
                    {
                        "sessionId": "s-sec",
                        "operation": "extension:invoke-action",
                        "payload": {
                            "actionId": find_action(after_preset, "Continue to Credentials & Model"),
                            "formValues": {"name": "TwoOriginTest", "endpoint": origin2_base, "website": ""},
                        },
                    },
                )
                host_form.reconcile(step2_o2["root"])
                pw_2 = next(fid for fid, meta in host_form.fields.items() if meta["kind"] == "Form.PasswordField")
                assert pw_2 != pw_1
                assert host_form.values[pw_2] == "", "Reconciled PasswordField after endpoint switch must be empty"

                # Adversarial replay with stale pw_1 must NOT send secret-origin-1 to Origin 2
                replay_payload = dict(host_form.values)
                replay_payload[pw_1] = "secret-origin-1"
                step2_o2_disc = request(
                    "session.call",
                    {
                        "sessionId": "s-sec",
                        "operation": "extension:invoke-action",
                        "payload": {
                            "actionId": find_action(step2_o2, "Discover Models"),
                            "formValues": replay_payload,
                        },
                    },
                )
                assert all("secret-origin-1" not in rec[2] for rec in srv2.records), srv2.records
                host_form.reconcile(step2_o2_disc["root"])

                # Reset Credentials discards typed draft and rotates field ID
                host_form.change(pw_2, "temp-draft-secret")
                step2_o2_reset = request(
                    "session.call",
                    {
                        "sessionId": "s-sec",
                        "operation": "extension:invoke-action",
                        "payload": {"actionId": find_action(step2_o2_disc, "Reset Credentials")},
                    },
                )
                host_form.reconcile(step2_o2_reset["root"])
                pw_3 = next(fid for fid, meta in host_form.fields.items() if meta["kind"] == "Form.PasswordField")
                assert pw_3 != pw_2 and host_form.values[pw_3] == ""

                # Discover Models with secret-origin-2 filters leaked key IDs from /models
                host_form.change(pw_3, "secret-origin-2")
                disc_filtered = request(
                    "session.call",
                    {
                        "sessionId": "s-sec",
                        "operation": "extension:invoke-action",
                        "payload": {
                            "actionId": find_action(step2_o2_reset, "Discover Models"),
                            "formValues": dict(host_form.values),
                        },
                    },
                )
                status_text = disc_filtered["root"]["children"][0]["props"]["text"]
                assert "gpt-4.1-mini" in status_text and "secret-origin-2" not in status_text, status_text

                # Save bound to Origin 2
                mp_saved = request(
                    "session.call",
                    {
                        "sessionId": "s-sec",
                        "operation": "extension:invoke-action",
                        "payload": {
                            "actionId": find_action(disc_filtered, "Test & Save Provider"),
                            "formValues": dict(host_form.values),
                        },
                    },
                )
                assert any(r["props"]["title"] == "TwoOriginTest" for r in items_in_view(mp_saved))
                assert all(rec[2] == "Bearer secret-origin-2" for rec in srv2.records if rec[0] == "POST")
                assert len(srv1.records) == 0, f"Origin 1 should have received 0 calls, got {srv1.records}"

                # Verify actual SDK storage file <data>/easydict/storage.json has no key
                sdk_storage = Path(folder) / "easydict" / "storage.json"
                assert sdk_storage.is_file(), f"Expected SDK storage file at {sdk_storage}"
                sdk_text = sdk_storage.read_text(encoding="utf-8")
                assert "secret-origin-2" not in sdk_text and '"apiKey"' not in sdk_text

                # Edit saved provider -> switch to Origin 1 without entering key: must NOT send secret-origin-2 to Origin 1
                row = next(r for r in items_in_view(mp_saved) if r["props"]["title"] == "TwoOriginTest")
                edit_aid = next(a["id"] for a in mp_saved["actions"] if a["title"] == "Edit Provider" and a["id"] in row["props"]["actionIds"])
                edit_s1 = request(
                    "session.call",
                    {"sessionId": "s-sec", "operation": "extension:invoke-action", "payload": {"actionId": edit_aid}},
                )
                edit_s2 = request(
                    "session.call",
                    {
                        "sessionId": "s-sec",
                        "operation": "extension:invoke-action",
                        "payload": {
                            "actionId": find_action(edit_s1, "Continue to Credentials & Model"),
                            "formValues": {"name": "TwoOriginTest", "endpoint": origin1_base, "website": ""},
                        },
                    },
                )
                edit_pw = next(n["props"]["id"] for n in edit_s2["root"]["children"] if n["type"] == "Form.PasswordField")
                request(
                    "session.call",
                    {
                        "sessionId": "s-sec",
                        "operation": "extension:invoke-action",
                        "payload": {
                            "actionId": find_action(edit_s2, "Test Provider"),
                            "formValues": {edit_pw: "", "model": "origin1-model"},
                        },
                    },
                )
                assert all("secret-origin-2" not in rec[2] for rec in srv1.records), srv1.records
                request("session.dispose", {"sessionId": "s-sec"})

                # Search Word triggering echo-secret on Origin 2 (with original key re-saved via Edit)
                # Verify secret-origin-2 never appears in search view, cache, or favorites
                mp_reopen = request("session.open", {"sessionId": "s-sec2", "commandName": "manage-providers", "preferences": {}})
                row2 = next(r for r in items_in_view(mp_reopen) if r["props"]["title"] == "TwoOriginTest")
                edit2 = request("session.call", {"sessionId": "s-sec2", "operation": "extension:invoke-action", "payload": {"actionId": next(a["id"] for a in mp_reopen["actions"] if a["title"] == "Edit Provider" and a["id"] in row2["props"]["actionIds"])}})
                edit2_s2 = request("session.call", {"sessionId": "s-sec2", "operation": "extension:invoke-action", "payload": {"actionId": find_action(edit2, "Continue to Credentials & Model"), "formValues": {"name": "TwoOriginTest", "endpoint": origin2_base, "website": ""}}})
                edit2_pw = next(n["props"]["id"] for n in edit2_s2["root"]["children"] if n["type"] == "Form.PasswordField")
                request("session.call", {"sessionId": "s-sec2", "operation": "extension:invoke-action", "payload": {"actionId": find_action(edit2_s2, "Save Without Testing"), "formValues": {edit2_pw: "secret-origin-2", "model": "gpt-4.1-mini"}}})
                request("session.dispose", {"sessionId": "s-sec2"})

                echo_search = request(
                    "session.open",
                    {
                        "sessionId": "s-echo",
                        "commandName": "easydict",
                        "argumentValues": {"queryText": "echo-secret"},
                        "preferences": {
                            "language1": "zh-CHS",
                            "language2": "en",
                            "enableYoudaoDictionary": False,
                            "enableLingueeDictionary": False,
                            "enableBingTranslate": False,
                            "enableDeepLXTranslate": False,
                        },
                    },
                )
                echo_rows = items_in_view(echo_search)
                assert any(r["props"]["subtitle"] == "TwoOriginTest" and "unsafe response" in r["props"]["title"] for r in echo_rows), echo_rows
                request("session.dispose", {"sessionId": "s-echo"})
                request("shutdown", {})
                assert proc.wait(timeout=10) == 0
            finally:
                if proc.poll() is None:
                    proc.kill()

        # Part B: Old persisted plaintext profiles in <data>/easydict/storage.json
        with TemporaryDirectory() as legacy_dir:
            extra_env = setup_test_keychain(legacy_dir)
            sdk_dir = Path(legacy_dir) / "easydict"
            sdk_dir.mkdir(parents=True, exist_ok=True)
            sdk_storage = sdk_dir / "storage.json"
            sdk_storage.write_text(
                json.dumps(
                    {
                        "providers": [
                            {
                                "id": "legacy-prof-1",
                                "adapter": "openai-compatible",
                                "preset": "custom",
                                "name": "Old Plaintext Profile",
                                "endpoint": origin1_base,
                                "model": "origin1-model",
                                "apiKey": "old-plaintext-secret",
                                "enabled": True,
                            }
                        ],
                        "providerOrder": ["ai:legacy-prof-1", "builtin:translation:Bing"],
                        "details": False,
                        "ocrLanguage": "ja-JP",
                        "favorites": [
                            {"word": "saved", "fromLanguage": "en", "toLanguage": "zh-CHS", "services": []}
                        ],
                    }
                ),
                encoding="utf-8",
            )
            srv1.records.clear()
            proc, request = start_session(binary, legacy_dir, host_platform(), None, extra_env)
            try:
                # Searching must NOT migrate or send old-plaintext-secret
                request(
                    "session.open",
                    {
                        "sessionId": "s-old-search",
                        "commandName": "easydict",
                        "argumentValues": {"queryText": "hello"},
                        "preferences": {
                            "language1": "zh-CHS",
                            "language2": "en",
                            "enableYoudaoDictionary": False,
                            "enableLingueeDictionary": False,
                            "enableBingTranslate": False,
                            "enableDeepLXTranslate": False,
                        },
                    },
                )
                assert all("old-plaintext-secret" not in rec[2] for rec in srv1.records), srv1.records
                request("session.dispose", {"sessionId": "s-old-search"})

                # Storage file must have apiKey stripped and all other preferences preserved
                stripped = json.loads(sdk_storage.read_text(encoding="utf-8"))
                stripped_raw = sdk_storage.read_text(encoding="utf-8")
                assert "old-plaintext-secret" not in stripped_raw
                assert '"apiKey"' not in stripped_raw
                assert stripped["details"] is False
                assert stripped["ocrLanguage"] == "ja-JP"
                assert stripped["providerOrder"] == ["ai:legacy-prof-1", "builtin:translation:Bing"]
                assert len(stripped["favorites"]) == 1
                assert stripped["providers"][0]["name"] == "Old Plaintext Profile"

                # Explicit re-entry works and stores secret without writing to storage.json
                mp = request("session.open", {"sessionId": "s-old-mp", "commandName": "manage-providers", "preferences": {}})
                row = next(r for r in items_in_view(mp) if r["props"]["title"] == "Old Plaintext Profile")
                s1 = request("session.call", {"sessionId": "s-old-mp", "operation": "extension:invoke-action", "payload": {"actionId": next(a["id"] for a in mp["actions"] if a["title"] == "Edit Provider" and a["id"] in row["props"]["actionIds"])}})
                s2 = request("session.call", {"sessionId": "s-old-mp", "operation": "extension:invoke-action", "payload": {"actionId": find_action(s1, "Continue to Credentials & Model"), "formValues": {"name": "Old Plaintext Profile", "endpoint": origin1_base, "website": ""}}})
                pw_re = next(n["props"]["id"] for n in s2["root"]["children"] if n["type"] == "Form.PasswordField")
                mp_after = request("session.call", {"sessionId": "s-old-mp", "operation": "extension:invoke-action", "payload": {"actionId": find_action(s2, "Save Without Testing"), "formValues": {pw_re: "sk-explicit-reentry", "model": "origin1-model"}}})
                assert any(r["props"]["title"] == "Old Plaintext Profile" for r in items_in_view(mp_after))
                assert "sk-explicit-reentry" not in sdk_storage.read_text(encoding="utf-8")
                request("session.dispose", {"sessionId": "s-old-mp"})
                request("shutdown", {})
                assert proc.wait(timeout=10) == 0
            finally:
                if proc.poll() is None:
                    proc.kill()
    finally:
        srv1.shutdown()
        srv2.shutdown()
        t1.join(timeout=5)
        t2.join(timeout=5)


def run_production_smoke(binary):
    with TemporaryDirectory() as folder:
        proc, request = start_session(binary, folder, host_platform(), None)
        try:
            for cmd in ("easydict", "manage-providers", "ocr-language", "favorites"):
                res = request(
                    "session.open",
                    {
                        "sessionId": f"smoke-{cmd}",
                        "commandName": cmd,
                        "preferences": {"enableAutomaticQuerySelectedText": False},
                    },
                )
                assert res["mode"] == "view", (cmd, res)
                request("session.dispose", {"sessionId": f"smoke-{cmd}"})

            ocr = request("session.open", {"sessionId": "smoke-ocr", "commandName": "ocr", "preferences": {}})
            assert ocr["mode"] == "no-view" and "unavailable" in ocr["message"].lower()
            request("session.dispose", {"sessionId": "smoke-ocr"})

            request("shutdown", {})
            assert proc.wait(timeout=10) == 0
        finally:
            if proc.poll() is None:
                proc.kill()
    print("Easy Dictionary production smoke passed")


if __name__ == "__main__":
    bin_path = Path(sys.argv[1]).resolve()
    if "--production-smoke" in sys.argv:
        run_production_smoke(bin_path)
    else:
        run_fixture_suite(bin_path)
