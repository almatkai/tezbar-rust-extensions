"""Protocol tests for the share-and-mail lane. Run through tools/verify.py.

Every Port gets the origin of a local server, so nothing here reaches a real service.
"""
import base64
import json
from pathlib import Path
import sys
import time
from urllib.parse import parse_qs

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
YES, NO = {"response": 1}, {"response": 0}
DEAD = "http://127.0.0.1:9"  # Nothing listens there.
OPEN, COPY, ASK, SETTINGS = "host.shell.open", "host.clipboard.write", "host.dialog.confirm", "host.settings.open"
READ, SELECTION, PASTE = "host.clipboard.read", "host.selection.read", "host.clipboard.pasteText"
HIDE, AI = "host.window.visibility", "host.ai.ask"
TEXT = "Привет 🙂 & <b>"


def calls(port, method):
    return [params for name, params in port.calls if name == method]


def copied(port):
    return [c["text"] for c in calls(port, COPY)]


def opened(port):
    return [c["target"] for c in calls(port, OPEN)]


def low(headers):
    return {name.lower(): value for name, value in headers.items()}


def said(reply):
    """Every notice of a reply, and the message of a command without a view."""
    lines = [e.get("title") or "" for e in reply.get("effects") or []]
    return " ".join([*lines, reply.get("message") or ""])


def markdown(view):
    return view["root"]["props"]["markdown"]


def fields(view):
    """The fields of a form by id, with their options."""
    found = {}
    for node in view["root"]["children"]:
        if node["type"].startswith("Form.") and "id" in node["props"]:
            options = [(c["props"]["value"], c["props"]["title"]) for c in node.get("children") or []]
            found[node["props"]["id"]] = {**node["props"], "options": options}
    return found


def dropdown(view):
    return view["root"]["props"]["searchBarAccessory"]["props"]


def shown(view):
    return json.dumps(view, ensure_ascii=False)


class Service:
    """Answers through `handler(method, path, query, headers, body)` for one host, and first with
    whatever a test puts in `fail`. `log` has the method and the path of every request."""

    def __init__(self, host, handler):
        self.host, self.handler, self.fail, self.log, self.bodies = host, handler, [], [], []

    def __call__(self, method, host, path, query, headers, body):
        assert host == self.host, host
        self.log.append((method, path))
        if self.fail:
            return self.fail.pop(0)
        if low(headers).get("content-type", "").startswith("application/json"):
            body = json.loads(body)
        self.bodies.append(body)
        return self.handler(method, path, parse_qs(query), low(headers), body)


def host(**more):
    """Synthetic host effects. `answers` are the answers to the questions; the default is yes."""
    answers = more.pop("answers", None)
    ask = (lambda _: answers.pop(0)) if answers is not None else YES
    return {OPEN: True, COPY: True, ASK: ask, SETTINGS: True, PASTE: True, HIDE: True, **more.pop("effects", {})}


def recovers(port, service, command, good, key=None, **arguments):
    """Each kind of failure gives a page with Refresh, and Refresh brings the real page.
    `key` names the preference with the key, which has to be asked for when it is missing."""
    bad = [((500, "x"), "HTTP 500"), ((429, {}), "rate limiting"), ((404, {}), "could not find"), ((200, "<html>"), "invalid JSON")]
    for answer, words in bad:
        service.fail = [answer]
        session, view = port.open(command, **arguments)
        assert words in shown(view), view
        good(port.act(session, action(view, "Refresh")))
    if key:
        service.fail = [(401, {"error": "bad " + arguments["preferences"][key]})]
        session, view = port.open(command, **arguments)
        assert arguments["preferences"][key] not in shown(view)
        port.act(session, action(view, "Open Settings"))
        assert calls(port, SETTINGS)
        before = len(service.log)
        empty = {**arguments, "preferences": {**arguments["preferences"], key: " "}}
        _, view = port.open(command, **empty)
        assert action(view, "Open Settings") and len(service.log) == before, "Asked the service without a key"


def offline(data, slug, command, **arguments):
    """Without a network there is a page with a reason, not an empty one."""
    with Port(BINS, LANE, slug, data / "offline", host(), DEAD) as port:
        _, view = port.open(command, **arguments)
        assert action(view, "Refresh") and "could not" in shown(view).lower(), view


# 0x0

def test_0x0_uploads_lists_and_deletes(data):
    file = data / "отчёт 🙂.txt"
    file.write_text("file body", encoding="utf-8")
    gone, later = [], str(int(time.time()) + 3600)

    def handler(method, path, query, headers, body):
        assert method == "POST", method
        if path == "/":
            assert b'name="file"' in body and b"file body" in body
            return 200, "https://0x0.st/abc.txt\n", {"X-Token": "tok-secret", "X-Expires": later}
        assert path == "/abc.txt" and b"tok-secret" in body and b'name="delete"' in body
        gone.append(path)
        return 200, ""

    service = Service("0x0.st", handler)
    answers = [NO, YES, YES, NO, YES]
    with web(service) as (origin, _), Port(BINS, LANE, "0x0", data / "x", host(answers=answers), origin) as port:
        session, view = port.open("index")
        send = action(view, "Upload")
        port.act(session, send, file=[], error="Choose a file")
        port.act(session, send, file=[str(data)], error="is a folder")
        view = port.act(session, send, file=[str(file)])
        assert not service.log, "Uploaded after a no"
        service.fail = [(413, "too big")]
        port.act(session, action(view, "Upload"), file=[str(file)], error="too large")
        view = port.act(session, action(view, "Upload"), file=[str(file)])
        assert copied(port) == ["https://0x0.st/abc.txt"] and "https://0x0.st/abc.txt" in markdown(view)
        port.act(session, action(view, "Open in Browser"))
        assert opened(port) == ["https://0x0.st/abc.txt"]

        session, view = port.open("history")
        assert titles(view) == ["отчёт 🙂.txt"] and "tok-secret" not in shown(view)
        assert titles(port.search(session, "nothing")) == []
        view = port.search(session, "ОТЧЁТ")
        view = port.act(session, action(view, "Delete File"))
        assert titles(view) == ["отчёт 🙂.txt"] and not gone, "Deleted after a no"
        view = port.act(session, action(view, "Delete File"))
        assert gone == ["/abc.txt"] and titles(view) == [] and "deleted" in said(view)


def test_0x0_failures_and_own_servers(data):
    file = data / "a.bin"
    file.write_bytes(b"\0" * 10)

    def handler(method, path, query, headers, body):
        return (200, "https://files.example/x") if path == "/" else (403, "no")

    service = Service("files.example", handler)
    own = {"instanceUrl": "http://files.example/"}
    with web(service) as (origin, _), Port(BINS, LANE, "0x0", data / "x", host(), origin) as port:
        _, view = port.open("index", preferences={"instanceUrl": "not a link"})
        assert action(view, "Open Settings")
        session, view = port.open("index", preferences=own)
        for bad, words in [((500, "x"), "HTTP 500"), ((200, "<html>"), "link"), ((200, "javascript:1"), "link")]:
            service.fail = [bad]
            port.act(session, action(view, "Upload"), file=[str(file)], error=words)
        view = port.act(session, action(view, "Upload"), file=[str(file)])
        assert "Uploaded" in said(view)
        # No token came with this one, so it can only leave the list.
        session, view = port.open("history")
        assert "cannot be deleted" in shown(view)
        before = len(service.log)
        view = port.act(session, action(view, "Delete File"))
        assert titles(view) == [] and len(service.log) == before
    with Port(BINS, LANE, "0x0", data / "y", host(), DEAD) as port:
        session, view = port.open("index")
        port.act(session, action(view, "Upload"), file=[str(file)], error="reach")


# Litterbox

def test_litterbox_uploads_and_remembers(data):
    one, two = data / "one.txt", data / "два.txt"
    one.write_text("first"), two.write_text("second")
    bad = data / "run.EXE"
    bad.write_text("x")

    def handler(method, path, query, headers, body):
        assert (method, path) == ("POST", "/resources/internals/api.php")
        assert b"fileupload" in body and b"12h" in body and b'name="fileToUpload"' in body
        return 200, "https://litter.catbox.moe/" + ("one" if b"first" in body else "two") + ".txt"

    service = Service("litterbox.catbox.moe", handler)
    answers = [NO, YES, YES, NO, YES]
    with web(service) as (origin, _), Port(BINS, LANE, "litterbox", data / "x", host(answers=answers), origin) as port:
        session, view = port.open("upload-to-litterbox")
        assert [v for v, _ in fields(view)["time"]["options"]] == ["1h", "12h", "24h", "72h"]
        send = action(view, "Upload")
        port.act(session, send, file=[str(one), str(bad)], time="12h", error="does not accept")
        view = port.act(session, send, file=[str(one)], time="12h")
        assert not service.log, "Uploaded a refused file or after a no"
        view = port.act(session, action(view, "Upload"), file=[str(one), str(two)], time="12h")
        links = "https://litter.catbox.moe/one.txt\nhttps://litter.catbox.moe/two.txt"
        assert copied(port) == [links] and len(service.log) == 2

        session, view = port.open("recent-uploads")
        assert titles(view) == ["два.txt", "one.txt"] and "Expires in 11h" in shown(view)
        assert port.refresh(session)["mode"] == "view", "The time left does not update"
        port.act(session, action(view, "Copy URL", items(view)[1]))
        assert copied(port)[-1] == "https://litter.catbox.moe/one.txt"
        view = port.act(session, action(view, "Remove from List", items(view)[0]))
        assert titles(view) == ["one.txt"]

        # The second file fails: the first link is kept and the reason is shown.
        session, view = port.open("upload-to-litterbox")
        service.handler = lambda *_: (200, "https://litter.catbox.moe/again.txt") if len(service.log) == 3 else (500, "")
        view = port.act(session, action(view, "Upload"), file=[str(two), str(one)], time="12h")
        assert "1 of 2 uploaded" in markdown(view) and "HTTP 500" in markdown(view) and "again" in markdown(view)

        session, view = port.open("recent-uploads")
        assert titles(view) == ["два.txt", "one.txt"]
        view = port.act(session, action(view, "Clear All Recent Uploads"))
        assert len(titles(view)) == 2, "Cleared after a no"
        assert titles(port.act(session, action(view, "Clear All Recent Uploads"))) == []


def test_litterbox_uploads_selected_files(data):
    file = data / "a.txt"
    file.write_text("x")
    service = Service("litterbox.catbox.moe", lambda *_: (200, "https://litter.catbox.moe/a.txt"))
    effects = host(effects={SELECTION: RuntimeError("no file manager")})
    with web(service) as (origin, _), Port(BINS, LANE, "litterbox", data / "x", effects, origin) as port:
        session, view = port.open("upload-selected-finder-files")
        assert "could not be read" in markdown(view)
        port.effects[SELECTION] = []
        view = port.act(session, action(view, "Refresh"))
        assert "No files are selected" in markdown(view)
        port.effects[SELECTION] = [str(file)]
        view = port.act(session, action(view, "Refresh"))
        assert fields(view)["file"]["defaultValue"] == [str(file)] and calls(port, SELECTION)[-1] == {"kind": "files"}
        for bad, words in [((403, "x"), "refuses uploads"), ((200, "No files"), "Litterbox says: No files"), ((503, ""), "HTTP 503")]:
            service.fail = [bad]
            port.act(session, action(view, "Upload"), file=[str(file)], time="1h", error=words)
        view = port.act(session, action(view, "Upload"), file=[str(file)], time="1h")
        port.act(session, action(view, "Open in Browser"))
        assert opened(port) == ["https://litter.catbox.moe/a.txt"]


# paste.rs

def test_paste_rs_creates_pastes(data):
    def handler(method, path, query, headers, body):
        if method == "DELETE":
            return (200, "deleted") if path == "/a1" else (404, "gone")
        assert (method, path, headers["content-type"]) == ("POST", "/", "text/plain; charset=utf-8")
        return (206 if len(body) > 1000 else 201), f"https://paste.rs/a{len(service.bodies)}\n"

    service = Service("paste.rs", handler)
    answers = [NO, YES, YES, YES, NO, YES, YES]
    effects = host(answers=answers, effects={READ: "", SELECTION: "selected"})
    with web(service) as (origin, _), Port(BINS, LANE, "paste-rs", data, effects, origin) as port:
        session, view = port.open("create-paste", preferences={"language": "rs"})
        assert fields(view)["language"]["defaultValue"] == "rs" and len(fields(view)["language"]["options"]) == 29
        port.act(session, action(view, "Create Paste"), content=" \n", language="md", error="Enter some text")
        view = port.act(session, action(view, "Create Paste"), content=TEXT, language="md")
        assert not service.log, "Published after a no"
        assert TEXT in calls(port, ASK)[0]["message"]
        view = port.act(session, action(view, "Create Paste"), content=TEXT, language="md")
        assert service.bodies == [TEXT.encode()] and copied(port) == ["https://paste.rs/a1.md"]
        assert "https://paste.rs/a1.md" in markdown(view)

        port.open("paste-clipboard", error="clipboard has no text")
        port.effects[READ] = "я" * 1000
        _, reply = port.open("paste-clipboard")
        assert "only the first part" in said(reply) and copied(port)[-1] == "https://paste.rs/a2"
        _, reply = port.open("paste-selected-text", preferences={"language": "py"})
        assert copied(port)[-1] == "https://paste.rs/a3.py" and service.bodies[-1] == b"selected"

        session, view = port.open("recent-pastes")
        assert titles(view)[0] == "selected" and titles(view)[2] == TEXT and len(titles(view)) == 3
        view = port.act(session, action(view, "Toggle Details"))
        assert view["root"]["props"]["isShowingDetail"] and TEXT in shown(view)
        last = items(view)[2]
        port.act(session, action(view, "Copy Content", last))
        assert copied(port)[-1] == TEXT
        port.act(session, action(view, "Paste Content to App", last))
        assert calls(port, PASTE) == [{"text": TEXT}]
        view = port.act(session, action(view, "Delete Paste", last))
        assert len(titles(view)) == 3 and ("DELETE", "/a1") not in service.log, "Deleted after a no"
        view = port.act(session, action(view, "Delete Paste", items(view)[2]))
        assert ("DELETE", "/a1") in service.log and len(titles(view)) == 2
        # Already gone on the server: it still leaves the list.
        view = port.act(session, action(view, "Delete Paste", items(view)[1]))
        assert titles(view) == ["selected"]
        assert titles(port.act(session, action(view, "Remove from History"))) == []


def test_paste_rs_recovers_from_failures(data):
    service = Service("paste.rs", lambda *_: (201, "https://paste.rs/ok"))
    effects = host(effects={READ: "text", SELECTION: RuntimeError("none")})
    with web(service) as (origin, _), Port(BINS, LANE, "paste-rs", data, effects, origin) as port:
        port.open("paste-selected-text", error="could not read the selection")
        session, view = port.open("create-paste")
        for bad, words in [((500, "<html>"), "HTTP 500"), ((429, "slow"), "rate limiting"), ((400, "Too odd"), "Too odd"),
                           ((201, "https://evil.example/a"), "link"), ((200, "https://paste.rs/a"), "unexpected")]:
            service.fail = [bad]
            port.act(session, action(view, "Create Paste"), content="keep", language="", error=words)
        service.fail = [(503, "")]
        port.open("paste-clipboard", error="HTTP 503")
        _, reply = port.open("paste-clipboard")
        assert "clipboard" in said(reply) and copied(port) == ["https://paste.rs/ok"]
        _, view = port.open("recent-pastes")
        assert titles(view) == ["text"]
    with Port(BINS, LANE, "paste-rs", data, effects, DEAD) as port:
        port.open("paste-clipboard", error="reach")


# Pastefy

def test_pastefy_creates_plain_and_encrypted_pastes(data):
    def handler(method, path, query, headers, body):
        if path == "/api/v2/user/folders":
            assert headers["authorization"] == "Bearer key-1"
            return 200, [{"id": "f1", "name": "Работа", "children": [{"id": "f2", "name": "2030"}]}]
        assert (method, path) == ("POST", "/api/v2/paste")
        return 200, {"success": True, "paste": {"id": "Ab1"}}

    service = Service("pastefy.app", handler)
    answers = [NO, YES, YES, YES]
    with web(service) as (origin, _), Port(BINS, LANE, "pastefy", data, host(answers=answers), origin) as port:
        # Without a key: no request for folders, no private pastes, no Authorization header.
        session, view = port.open("pastefy", preferences={"afterCreate": "nothing"})
        assert [v for v, _ in fields(view)["visibility"]["options"]] == ["UNLISTED", "PUBLIC"] and not service.log
        values = {"title": "a.txt", "content": TEXT, "visibility": "PUBLIC", "encrypted": False, "password": "", "expire_at": ""}
        port.act(session, action(view, "Create Paste"), **{**values, "content": " "}, error="Enter the content")
        port.act(session, action(view, "Create Paste"), **{**values, "expire_at": "2001-01-01"}, error="in the past")
        view = port.act(session, action(view, "Create Paste"), **values)
        assert not service.log, "Published after a no"
        view = port.act(session, action(view, "Create Paste"), **values)
        assert service.bodies[-1] == {"title": "a.txt", "content": TEXT, "encrypted": False, "visibility": "PUBLIC"}
        assert not copied(port) and not opened(port) and "https://pastefy.app/Ab1" in markdown(view)

        key = {"apiKey": "key-1", "rememberVisibility": True}
        session, view = port.open("pastefy", preferences=key)
        assert fields(view)["folder"]["options"] == [("", "None"), ("f1", "Работа"), ("f2", "Работа/2030")]
        assert fields(view)["visibility"]["defaultValue"] == "PUBLIC"
        sealed = {**values, "visibility": "PRIVATE", "encrypted": True, "folder": "f2", "expire_at": "2090-01-02T03:04:05Z"}
        view = port.act(session, action(view, "Create Paste"), **sealed)
        sent = service.bodies[-1]
        assert (sent["folder"], sent["visibility"], sent["expire_at"]) == ("f2", "PRIVATE", "2090-01-02 03:04:05")
        assert base64.b64decode(sent["content"]).startswith(b"Salted__") and TEXT not in json.dumps(sent, ensure_ascii=False)
        link = copied(port)[-1]
        assert link.startswith("https://pastefy.app/Ab1#") and opened(port) == [link]
        assert link.split("#")[1] not in markdown(view) and link.split("#")[1] not in calls(port, ASK)[-1]["message"]

        # A password of one's own stays out of the link and out of the notices.
        session, view = port.open("pastefy", preferences={**key, "afterCreate": "copyOnly"})
        assert fields(view)["encrypted"]["defaultValue"] is True and fields(view)["visibility"]["defaultValue"] == "PRIVATE"
        view = port.act(session, action(view, "Create Paste"), **{**values, "password": "мой пароль"})
        assert service.bodies[-1]["encrypted"] is True and copied(port)[-1] == "https://pastefy.app/Ab1"
        assert "мой пароль" not in shown(view) and len(opened(port)) == 1


def test_pastefy_lists_and_deletes(data):
    pastes = {str(n): {"id": str(n), "title": f"Note {n}", "content": f"body {n}", "type": "PASTE"} for n in range(12)}
    pastes["m"] = {"id": "m", "title": "Multi", "type": "MULTI_PASTE", "content": json.dumps([{"name": "a", "contents": "```x"}])}

    def handler(method, path, query, headers, body):
        assert headers["authorization"] == "Bearer key-1"
        if method == "DELETE":
            del pastes[path.rsplit("/", 1)[1]]
            return 200, {"success": True}
        page, search = int(query["page"][0]), query.get("search", [""])[0]
        found = [p for p in pastes.values() if search in p["title"]]
        return 200, found[(page - 1) * 10:page * 10]

    service = Service("pastefy.app", handler)
    arguments = {"preferences": {"apiKey": "key-1"}}
    with web(service) as (origin, _), Port(BINS, LANE, "pastefy", data, host(answers=[NO, YES]), origin) as port:
        session, view = port.open("pastefy-list", **arguments)
        assert len(titles(view)) == 10 and view["root"]["props"]["pagination"]["hasMore"]
        view = port.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        assert len(titles(view)) == 13 and "````" in shown(view)
        view = port.search(session, "Note 3")
        assert titles(view) == ["Note 3"]
        port.act(session, action(view, "Copy Content"))
        port.act(session, action(view, "Paste Content to App"))
        port.act(session, action(view, "Copy URL"))
        assert copied(port) == ["body 3", "https://pastefy.app/3"] and calls(port, PASTE) == [{"text": "body 3"}]
        view = port.act(session, action(view, "Delete Paste"))
        assert "3" in pastes, "Deleted after a no"
        view = port.act(session, action(view, "Delete Paste"))
        assert "3" not in pastes and titles(view) == []
        recovers(port, service, "pastefy-list", lambda v: titles(v)[0] == "Note 0" or 1 / 0, "apiKey", **arguments)
        # The form still works when only the folders fail.
        service.fail = [(500, "")]
        _, view = port.open("pastefy", **arguments)
        assert "folder" not in fields(view)
        port.effects[ASK] = YES
        service.fail = [(200, []), (500, "")]
        session, view = port.open("pastefy", **arguments)
        port.act(session, action(view, "Create Paste"), content="x", visibility="PUBLIC", error="HTTP 500")
    offline(data, "pastefy", "pastefy-list", **arguments)


# One-Time Secret

def test_one_time_secret_sends_without_showing_the_secret(data):
    def handler(method, path, query, headers, body):
        assert (method, path) == ("POST", "/api/v2/secret/conceal")
        if body["secret"]["secret"] == "odd":
            return 200, {"success": True, "record": {"secret": {"key": "old"}}}
        return 200, {"success": True, "record": {"receipt": {"secret_identifier": "sec1"}}}

    service = Service("eu.onetimesecret.com", handler)
    eu, answers = {"region": "eu"}, [NO, YES, YES, NO, YES]
    effects = host(answers=answers, effects={READ: "  "})
    with web(service) as (origin, _), Port(BINS, LANE, "one-time-secret", data, effects, origin) as port:
        session, view = port.open("index", preferences=eu)
        assert fields(view)["lifetime"]["defaultValue"] == "3600"
        values = {"secret": "пароль 🙂", "passphrase": "phrase-123", "lifetime": "300"}
        port.act(session, action(view, "Send Secret"), **{**values, "secret": ""}, error="Enter the secret")
        port.act(session, action(view, "Send Secret"), **{**values, "passphrase": "short"}, error="at least 8")
        view = port.act(session, action(view, "Send Secret"), **values)
        assert not service.log, "Sent after a no"
        service.fail = [(422, {"message": "bad пароль 🙂 with phrase-123"})]
        reply = port.act(session, action(view, "Send Secret"), **values)
        assert "bad *** with ***" in said(reply), reply
        view = port.act(session, action(view, "Send Secret"), **values)
        assert service.bodies[-1] == {"secret": {"secret": "пароль 🙂", "ttl": 300, "passphrase": "phrase-123"}}
        assert copied(port) == ["https://eu.onetimesecret.com/secret/sec1"]
        assert "пароль 🙂" not in shown(view) and "пароль 🙂" not in shown(port.calls)
        _, view = port.open("index", preferences=eu)
        assert fields(view)["lifetime"]["defaultValue"] == "300", "The last lifetime is not remembered"

        port.open("send-from-clipboard", preferences=eu, error="no text")
        port.effects[READ] = "odd"
        _, reply = port.open("send-from-clipboard", preferences=eu)
        assert "Nothing was sent" in said(reply) and len(copied(port)) == 1
        _, reply = port.open("send-from-clipboard", preferences={**eu, "lifetime": "86400"})
        assert service.bodies[-1] == {"secret": {"secret": "odd", "ttl": 86400}}
        assert copied(port)[-1] == "https://eu.onetimesecret.com/secret/old" and "odd" not in said(reply)
        port.effects[ASK] = YES
        service.fail = [(500, "")]
        port.open("send-from-clipboard", preferences=eu, error="HTTP 500")


def test_one_time_secret_recent(data):
    burned = []

    def handler(method, path, query, headers, body):
        assert headers["authorization"] == "Basic " + base64.b64encode(b"me:tok-1").decode()
        if path == "/api/v2/private/recent":
            return 200, {"records": [{"key": "aaa", "secret_shortid": "a", "created": 1700000000, "receipt_ttl": 7200,
                                      "is_burned": "aaa" in burned},
                                     {"key": "bbb", "shortid": "b", "secret_identifier": "sb", "state": "revealed"}]}
        if path == "/api/v2/private/aaa":
            return 200, {"record": {"key": "aaa", "secret_identifier": "sa"}}
        assert (method, path, body) == ("POST", "/api/v2/private/aaa/burn", {"continue": "true"})
        burned.append("aaa")
        return 200, {"success": True}

    service = Service("uk.onetimesecret.com", handler)
    arguments = {"preferences": {"username": "me", "apiToken": "tok-1"}}
    with web(service) as (origin, _), Port(BINS, LANE, "one-time-secret", data, host(answers=[NO, YES]), origin) as port:
        session, view = port.open("recent-secrets", **arguments)
        assert [(i["title"], i["subtitle"]) for i in items(view)] == [("a", "New"), ("b", "Revealed")]
        assert "2h 0m left" in shown(view)
        port.act(session, action(view, "Copy Share Link"))
        port.act(session, action(view, "Open in Browser", items(view)[1]))
        port.act(session, action(view, "View Receipt"))
        site = "https://uk.onetimesecret.com"
        assert copied(port) == [site + "/secret/sa"] and opened(port) == [site + "/secret/sb", site + "/receipt/aaa"]
        view = port.act(session, action(view, "Burn Secret"))
        assert not burned, "Burned after a no"
        view = port.act(session, action(view, "Burn Secret"))
        assert burned == ["aaa"] and items(view)[0]["subtitle"] == "Burned"
        assert "Burn Secret" not in [a["title"] for a in view["actions"]]
        recovers(port, service, "recent-secrets", lambda v: len(titles(v)) == 2 or 1 / 0, "apiToken", **arguments)
    offline(data, "one-time-secret", "recent-secrets", **arguments)


# SimpleLogin

def test_simple_login(data):
    aliases = [{"id": n, "email": f"a{n}@sl.example", "enabled": n != 2, "pinned": False, "nb_forward": n,
                "mailboxes": [{"id": 1, "email": "me@box.example"}, {"id": 2, "email": "два@box.example"}]} for n in range(1, 24)]
    can = {"can_create": True}

    def handler(method, path, query, headers, body):
        assert headers["authentication"] == "key-1"
        parts = path.split("/")
        if path == "/api/alias/random/new":
            assert body["note"]
            return 201, {"id": 9, "email": "rnd@sl.example"}
        if path == "/api/v5/alias/options":
            return 200, {**can, "prefix_suggestion": "", "suffixes": [{"suffix": ".x@sl.example", "signed_suffix": "signed-x"}]}
        if path == "/api/v2/mailboxes":
            return 200, {"mailboxes": [{"id": 1, "email": "me@box.example", "verified": True, "default": True},
                                       {"id": 3, "email": "new@box.example", "verified": False, "default": False}]}
        if path == "/api/v3/alias/custom/new":
            return 201, {"email": body["alias_prefix"] + ".x@sl.example"}
        if path == "/api/v2/aliases":
            found = [a for a in aliases if "disabled" not in query or not a["enabled"]]
            found = [a for a in found if not body or body["query"] in a["email"]]
            page = int(query["page_id"][0])
            return 200, {"aliases": found[page * 20:page * 20 + 20]}
        alias = next(a for a in aliases if str(a["id"]) == parts[3])
        if method == "PATCH":
            alias["pinned"] = body["pinned"]
            return 200, {"ok": True}
        assert (method, parts[4]) == ("POST", "toggle")
        alias["enabled"] = not alias["enabled"]
        return 200, {"enabled": alias["enabled"]}

    service = Service("app.simplelogin.io", handler)
    arguments = {"preferences": {"apiKey": "key-1"}}
    with web(service) as (origin, _), Port(BINS, LANE, "simple-login", data, host(answers=[NO, YES]), origin) as port:
        _, reply = port.open("create-random-alias", **arguments)
        assert copied(port) == ["rnd@sl.example"] and "rnd@sl.example" in said(reply)
        port.open("create-random-alias", error="API key")
        service.fail = [(400, {"error": "Limit reached for key-1"})]
        port.open("create-random-alias", **arguments, error="Limit reached for ***")

        session, view = port.open("create-custom-alias", **arguments)
        form = fields(view)
        assert form["mailbox_ids"]["options"] == [("1", "me@box.example")] and form["mailbox_ids"]["defaultValue"] == ["1"]
        values = {"alias_prefix": "shop", "signed_suffix": "signed-x", "mailbox_ids": ["1"], "note": TEXT, "name": ""}
        port.act(session, action(view, "Create Alias"), **{**values, "alias_prefix": "Магазин"}, error="small Latin")
        view = port.act(session, action(view, "Create Alias"), **values)
        assert service.bodies[-1] == {"alias_prefix": "shop", "signed_suffix": "signed-x", "mailbox_ids": [1], "note": TEXT}
        assert copied(port)[-1] == "shop.x@sl.example" and "shop" in markdown(view)
        can["can_create"] = False
        session, view = port.open("create-custom-alias", **arguments)
        port.act(session, action(view, "Upgrade Plan"))
        assert opened(port) == ["https://app.simplelogin.io/dashboard/pricing"]
        can["can_create"] = True

        session, view = port.open("my-aliases", **arguments)
        assert len(titles(view)) == 20 and view["root"]["props"]["pagination"]["hasMore"]
        view = port.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        assert len(titles(view)) == 23 and not view["root"]["props"]["pagination"]["hasMore"]
        view = port.act(session, action(view, "Pin"))
        assert aliases[0]["pinned"] and "Pinned" in shown(items(view)[0])
        view = port.act(session, action(view, "Disable"))
        assert aliases[0]["enabled"], "Disabled after a no"
        view = port.act(session, action(view, "Disable"))
        assert not aliases[0]["enabled"] and action(view, "Enable", items(view)[0])
        port.act(session, action(view, "Copy All Mailboxes"))
        assert copied(port)[-1] == "me@box.example, два@box.example"
        view = port.act(session, dropdown(view)["actionId"], value="disabled")
        assert titles(view) == ["a1@sl.example", "a2@sl.example"] and dropdown(view)["value"] == "disabled"
        assert titles(port.search(session, "a2")) == ["a2@sl.example"]
        recovers(port, service, "my-aliases", lambda v: len(titles(v)) == 20 or 1 / 0, "apiKey", **arguments)
        recovers(port, service, "create-custom-alias", lambda v: fields(v)["alias_prefix"], "apiKey", **arguments)
    offline(data, "simple-login", "my-aliases", **arguments)


# Addy

class Addy:
    def __init__(self):
        people = [{"id": "r1", "email": "me@box.example"}]
        self.aliases = {f"id{n}": {"id": f"id{n}", "email": f"a{n}@me.example", "description": f"Shop {n}", "from_name": None,
                                   "active": n != 1, "pinned": n == 2, "deleted_at": "2026-01-01 00:00:00" if n == 3 else None,
                                   "emails_forwarded": n, "recipients": people} for n in range(4)}
        self.format, self.default, self.made = "custom", "me.example", []

    def __call__(self, method, path, query, headers, body):
        assert headers["authorization"] == "Bearer key-1" and headers["x-requested-with"] == "XMLHttpRequest"
        parts = path.removeprefix("/api/v1/").split("/")
        if parts == ["domain-options"]:
            return 200, {"data": ["me.example", "shared.example"], "sharedDomains": ["shared.example"],
                         "defaultAliasDomain": self.default, "defaultAliasFormat": self.format}
        if parts == ["recipients"]:
            return 200, {"data": [{"id": "r1", "email": "me@box.example"}]}
        if (method, parts) == ("POST", ["aliases"]):
            self.made.append(body)
            return 201, {"data": {"id": "new", "email": f"{body.get('local_part', 'random')}@{body['domain']}"}}
        if (method, parts) == ("GET", ["aliases"]):
            assert query["filter[deleted]"] == ["with"] and query["page[size]"] == ["100"]
            page, rows = int(query["page[number]"][0]), list(self.aliases.values())
            return 200, {"data": rows[:2] if page == 1 else rows[2:], "meta": {"current_page": page, "last_page": 2}}
        alias = self.aliases[parts[1] if len(parts) > 1 else body["id"]]
        if parts[0] == "aliases":
            if method == "GET":
                return 200, {"data": alias}
            if method == "DELETE":
                alias["deleted_at"] = "2026-01-01 00:00:00"
                return 204, ""
            alias.update({"deleted_at": None} if parts[2:] == ["restore"] else body)
            return 200, {"data": alias}
        alias[{"active-aliases": "active", "pinned-aliases": "pinned"}[parts[0]]] = method == "POST"
        return (200, {"data": alias}) if method == "POST" else (204, "")


def sections(view):
    return {n["props"]["title"]: [c["props"]["title"] for c in n["children"]] for n in view["root"]["children"]}


def test_addy_manages_aliases(data):
    addy = Addy()
    service = Service("app.addy.io", addy)
    arguments = {"preferences": {"apiKey": "key-1"}}
    with web(service) as (origin, _), Port(BINS, LANE, "anonaddy", data, host(answers=[NO, YES, NO, YES]), origin) as port:
        session, view = port.open("list-aliases", **arguments)
        a = [f"a{n}@me.example" for n in range(4)]
        assert sections(view) == {"Pinned": [a[2]], "Active": [a[0]], "Inactive": [a[1]], "Deleted": [a[3]]}, sections(view)
        first = lambda v, title: next(i for i in items(v) if i["title"] == title)  # noqa: E731
        port.act(session, action(view, "Copy to Clipboard", first(view, a[0])))
        assert copied(port) == [a[0]] and calls(port, HIDE) == [{"visible": False}]
        port.act(session, action(view, "Paste to Active App", first(view, a[0])))
        assert calls(port, PASTE) == [{"text": a[0]}]
        view = port.act(session, action(view, "Deactivate", first(view, a[0])))
        assert addy.aliases["id0"]["active"], "Deactivated after a no"
        view = port.act(session, action(view, "Deactivate", first(view, a[0])))
        assert not addy.aliases["id0"]["active"] and a[0] in sections(view)["Inactive"]
        view = port.act(session, action(view, "Activate", first(view, a[1])))
        assert addy.aliases["id1"]["active"] and sections(view)["Active"] == [a[1]]
        view = port.act(session, action(view, "Unpin Alias", first(view, a[2])))
        view = port.act(session, action(view, "Pin Alias", first(view, a[1])))
        assert (addy.aliases["id1"]["pinned"], addy.aliases["id2"]["pinned"]) == (True, False)
        view = port.act(session, action(view, "Restore Alias", first(view, a[3])))
        assert addy.aliases["id3"]["deleted_at"] is None and "Deleted" not in sections(view)
        view = port.act(session, action(view, "Delete Alias", first(view, a[3])))
        assert addy.aliases["id3"]["deleted_at"] is None, "Deleted after a no"
        view = port.act(session, action(view, "Delete Alias", first(view, a[3])))
        assert sections(view)["Deleted"] == [a[3]]
        form = port.act(session, action(view, "Edit", first(view, a[2])))
        assert fields(form)["description"]["defaultValue"] == "Shop 2"
        view = port.act(session, action(form, "Save Changes"), description=TEXT, from_name="")
        assert addy.aliases["id2"]["description"] == TEXT and first(view, a[2])["subtitle"] == TEXT
        view = port.act(session, dropdown(view)["actionId"], value="deleted")
        assert sections(view) == {"Deleted": [a[3]]}
        assert titles(port.search(session, "nothing")) == []
        recovers(port, service, "list-aliases", lambda v: len(titles(v)) == 4 or 1 / 0, "apiKey", **arguments)
        # With the setting off the window stays.
        hidden = len(calls(port, HIDE))
        session, view = port.open("list-aliases", preferences={"apiKey": "key-1", "closeAfterCopy": False})
        port.act(session, action(view, "Copy to Clipboard"))
        assert len(calls(port, HIDE)) == hidden
    offline(data, "anonaddy", "list-aliases", **arguments)


def test_addy_creates_aliases(data):
    addy = Addy()
    service = Service("mail.example", addy)
    arguments = {"preferences": {"apiKey": "key-1", "endpoint": "http://mail.example/"}}
    answers = ["no idea", RuntimeError("no provider"), '{"local_part": "garden", "description": "Сад"}', '{"local_part": "garden", "description": "Сад"}']
    effects = host(effects={AI: lambda _: answers.pop(0), SELECTION: " help@store.example\n"})
    with web(service) as (origin, _), Port(BINS, LANE, "anonaddy", data, effects, origin) as port:
        _, reply = port.open("generate-alias", **arguments)
        assert addy.made[-1]["format"] == "random_characters" and copied(port) == ["random@me.example"]
        assert "random@me.example" in said(reply)
        service.fail = [(500, "")]
        port.open("generate-alias", **arguments, error="HTTP 500")

        session, view = port.open("create-alias", **arguments)
        assert fields(view)["format"]["value"] == "custom" and "local_part" in fields(view)
        port.act(session, action(view, "Create Alias"), local_part=" ", error="before the @")
        view = port.act(session, fields(view)["domain"]["actionId"], value="shared.example")
        assert "local_part" not in fields(view) and "custom" not in [v for v, _ in fields(view)["format"]["options"]]
        view = port.act(session, fields(view)["domain"]["actionId"], value="me.example")
        view = port.act(session, action(view, "Create Alias"), local_part="shop", description=TEXT, recipient_ids=["r1"])
        assert addy.made[-1] == {"domain": "me.example", "format": "custom", "local_part": "shop", "description": TEXT, "recipient_ids": ["r1"]}
        assert copied(port)[-1] == "shop@me.example" and "shop" in markdown(view)

        session, view = port.open("create-sender", **arguments)
        form = fields(view)
        assert form["recipient"]["defaultValue"] == "help@store.example"
        assert [v for v, _ in form["sender"]["options"]] == ["a0@me.example", "a2@me.example"]
        port.act(session, action(view, "Copy Address"), sender="a0@me.example", recipient="nobody", error="recipient")
        port.act(session, action(view, "Copy Address"), sender="a0@me.example", recipient="help@store.example")
        assert copied(port)[-1] == "a0+help=store.example@me.example"

        made = len(addy.made)
        session, view = port.open("create-alias-ai", **arguments)
        port.act(session, action(view, "Create Alias"), purpose="gardening", error="usable name")
        port.act(session, action(view, "Create Alias"), purpose="gardening", error="Tezbar AI did not answer")
        assert len(addy.made) == made
        port.act(session, action(view, "Create Alias"), purpose="gardening")
        assert addy.made[-1] == {"domain": "me.example", "format": "custom", "local_part": "garden", "description": "Сад"}
        assert "gardening" in calls(port, AI)[-1]["prompt"] and copied(port)[-1] == "garden@me.example"
        addy.default, addy.format = "shared.example", "uuid"
        session, view = port.open("create-alias-ai", **arguments)
        port.act(session, action(view, "Create Alias"), purpose="gardening")
        assert addy.made[-1] == {"domain": "shared.example", "format": "uuid", "description": "Сад"}
        recovers(port, service, "create-alias", lambda v: fields(v)["domain"], "apiKey", **arguments)


# Purelymail

class Purelymail:
    def __init__(self):
        good = {"passesMx": True, "passesSpf": True, "passesDkim": False, "passesDmarc": True}
        self.domains = [{"name": "mine.example", "isShared": False, "allowAccountReset": True, "dnsSummary": good},
                        {"name": "shared.co", "isShared": True, "dnsSummary": good}]
        self.users, self.rules, self.sent = ["me@mine.example", "вы@shared.co"], [], []

    def __call__(self, method, path, query, headers, body):
        assert method == "POST" and headers["purelymail-api-token"] == "tok-1"
        name = path.removeprefix("/api/v0/")
        self.sent.append((name, body))
        result = {}
        if name == "listDomains":
            result = {"domains": [d for d in self.domains if body["includeShared"] or not d["isShared"]]}
        elif name == "listUser":
            result = {"users": self.users}
        elif name == "listRoutingRules":
            result = {"rules": self.rules}
        elif name == "getOwnershipCode":
            result = {"code": "purelymail_ownership_proof=abc"}
        elif name == "checkAccountCredit":
            result = {"credit": "12.3456"}
        elif name == "createAppPassword":
            result = {"appPassword": "app-secret"}
        elif name == "createRoutingRule":
            self.rules.append({"id": len(self.rules) + 1, **body})
        elif name == "deleteRoutingRule":
            self.rules = [r for r in self.rules if r["id"] != body["routingRuleId"]]
        elif name == "deleteUser":
            self.users.remove(body["userName"])
        elif name == "addDomain" and body["domainName"] == "taken.example":
            return 200, {"type": "error", "code": "domainTaken", "message": "Taken"}
        return 200, {"type": "success", "result": result}

    def last(self, name):
        return next((body for sent, body in reversed(self.sent) if sent == name), None)


def test_purelymail_quick_commands(data):
    api = Purelymail()
    service = Service("purelymail.com", api)
    key = {"preferences": {"api_token": "tok-1"}}
    with web(service) as (origin, _), Port(BINS, LANE, "purelymail", data, host(answers=[NO, YES]), origin) as port:
        _, reply = port.open("check-account-credit", **key)
        assert "$12.35" in said(reply)
        service.fail = [(503, "")]
        port.open("check-account-credit", **key, error="HTTP 503")
        service.fail = [(200, {"type": "error", "code": "invalidToken", "message": "tok-1 is wrong"})]
        port.open("check-account-credit", **key, error="*** is wrong")
        port.open("check-account-credit", error="API token")

        _, reply = port.open("add-domain", **key, arguments={"domainName": " New.Example "})
        assert api.last("addDomain") == {"domainName": "new.example"} and "new.example" in said(reply)
        port.open("add-domain", **key, arguments={"domainName": "nope"}, error="example.com")
        port.open("add-domain", **key, arguments={"domainName": "taken.example"}, error="Taken. Get Ownership Code")

        _, reply = port.open("create-app-password", **key, arguments={"userHandle": "me@mine.example", "name": "Phone"})
        assert api.last("createAppPassword") == {"userHandle": "me@mine.example", "name": "Phone"}
        assert copied(port) == ["app-secret"] and "app-secret" not in shown(reply)

        arguments = {"userName": "me@mine.example", "appPassword": "app-secret"}
        _, reply = port.open("delete-app-password", **key, arguments=arguments)
        assert api.last("deleteAppPassword") is None, "Deleted after a no"
        _, reply = port.open("delete-app-password", **key, arguments=arguments)
        assert api.last("deleteAppPassword") == arguments and "app-secret" not in shown([reply, calls(port, ASK)])
        port.effects[ASK] = YES
        service.fail = [(200, {"type": "error", "code": "x", "message": "No app-secret here"})]
        port.open("delete-app-password", **key, arguments=arguments, error="No *** here")


def test_purelymail_domains(data):
    api = Purelymail()
    service = Service("purelymail.com", api)
    key = {"preferences": {"api_token": "tok-1"}}
    with web(service) as (origin, _), Port(BINS, LANE, "purelymail", data, host(answers=[NO, YES]), origin) as port:
        session, view = port.open("list-domains", **key)
        assert titles(view) == ["mine.example", "shared.co"]
        assert "Delete Domain" not in [a["title"] for a in view["actions"] if a["id"] in items(view)[1]["actionIds"]]
        view = port.act(session, dropdown(view)["actionId"], value=".co")
        assert titles(view) == ["shared.co"]
        view = port.act(session, dropdown(view)["actionId"], value="custom")
        view = port.act(session, action(view, "Toggle Details"))
        labels = {n["props"]["title"]: n["props"]["text"] for n in nodes(view["root"]) if n["type"].endswith("Label")}
        assert labels["DKIM"] == "Fails" and labels["MX"] == "Passes" and labels["Account reset"] == "Yes"
        form = port.act(session, action(view, "Add Domain"))
        view = port.act(session, action(form, "Add Domain"), domainName="more.example")
        assert api.last("addDomain") == {"domainName": "more.example"} and "Added" in said(view) and titles(view)
        form = port.act(session, action(view, "Update Settings"))
        assert fields(form)["allowAccountReset:mine.example"]["defaultValue"] is True
        view = port.act(session, action(form, "Save Settings"), **{"recheckDns:mine.example": True})
        assert api.last("updateDomainSettings") == {"name": "mine.example", "allowAccountReset": False,
                                                    "symbolicSubaddressing": False, "recheckDns": True}
        view = port.act(session, action(view, "Delete Domain"))
        assert api.last("deleteDomain") is None, "Deleted after a no"
        port.act(session, action(view, "Delete Domain"))
        assert api.last("deleteDomain") == {"name": "mine.example"}

        session, view = port.open("update-domain-settings", **key)
        assert fields(view)["domain"]["options"] == [("mine.example", "mine.example")]
        view = port.act(session, action(view, "Save Settings"), **{"allowAccountReset:mine.example": True})
        assert api.last("updateDomainSettings")["allowAccountReset"] is True and "Saved" in markdown(view)

        session, view = port.open("get-ownership-code", **key)
        assert "purelymail_ownership_proof=abc" in titles(view) and len(titles(view)) == 7
        port.act(session, action(view, "Copy Value", next(i for i in items(view) if "abc" in i["title"])))
        port.act(session, action(view, "Copy All Records as JSON"))
        assert copied(port)[0] == "purelymail_ownership_proof=abc" and len(json.loads(copied(port)[1])) == 7
        recovers(port, service, "list-domains", lambda v: len(titles(v)) == 2 or 1 / 0, "api_token", **key)
        recovers(port, service, "get-ownership-code", lambda v: len(titles(v)) == 7 or 1 / 0, "api_token", **key)
    offline(data, "purelymail", "list-domains", **key)


def test_purelymail_users_and_rules(data):
    api = Purelymail()
    service = Service("purelymail.com", api)
    key = {"preferences": {"api_token": "tok-1"}}
    answers = [NO, YES, YES, NO, YES]
    with web(service) as (origin, _), Port(BINS, LANE, "purelymail", data, host(answers=answers), origin) as port:
        session, view = port.open("list-users", **key)
        assert titles(view) == ["me@mine.example", "вы@shared.co"]
        port.act(session, action(view, "Copy All Users"))
        assert copied(port) == ["me@mine.example,вы@shared.co"]
        form = port.act(session, action(view, "Modify User"))
        port.act(session, action(form, "Save Changes"), enablePasswordReset="keep", error="Nothing was changed")
        change = {"newPassword": "новый", "enablePasswordReset": "off", "requireTwoFactorAuthentication": "on", "enableSearchIndexing": "keep"}
        form = port.act(session, action(form, "Save Changes"), **change)
        assert api.last("modifyUser") is None, "Changed after a no"
        view = port.act(session, action(form, "Save Changes"), **change)
        assert api.last("modifyUser") == {"userName": "me@mine.example", "newPassword": "новый",
                                          "enablePasswordReset": False, "requireTwoFactorAuthentication": True}
        assert "новый" not in shown([view, calls(port, ASK)])
        view = port.act(session, dropdown(view)["actionId"], value="shared.co")
        view = port.act(session, action(view, "Delete User"))
        assert api.users == ["me@mine.example"] and titles(view) == []

        session, view = port.open("create-user", **key)
        values = {"userName": "аня", "domainName": "mine.example", "password": "p1", "confirmPassword": "p2", "sendWelcomeEmail": True}
        port.act(session, action(view, "Create User"), **values, error="do not match")
        view = port.act(session, action(view, "Create User"), **{**values, "confirmPassword": "p1"})
        assert api.last("createUser") == {"userName": "аня", "domainName": "mine.example", "password": "p1",
                                          "enablePasswordReset": False, "enableSearchIndexing": False, "sendWelcomeEmail": True}
        assert "аня@mine" in markdown(view).replace("\\", "")

        session, view = port.open("create-routing-rule", **key)
        assert "matchUser" not in fields(view) and fields(view)["domainName"]["options"] == [("mine.example", "mine.example")]
        view = port.act(session, fields(view)["type"]["actionId"], value="prefix")
        rule = {"domainName": "mine.example", "matchUser": "shop", "targetAddresses": "a@b.example, c@d.example"}
        port.act(session, action(view, "Create Routing Rule"), **{**rule, "targetAddresses": "a@b.example, x"}, error="not an email")
        port.act(session, action(view, "Create Routing Rule"), **rule)
        assert api.last("createRoutingRule") == {**rule, "targetAddresses": ["a@b.example", "c@d.example"], "prefix": True, "catchall": False}

        session, view = port.open("list-routing-rules", **key)
        assert titles(view) == ["shop*@mine.example"] and items(view)[0]["subtitle"] == "→ a@b.example, c@d.example"
        view = port.act(session, action(view, "Delete Rule"))
        assert api.rules, "Deleted after a no"
        view = port.act(session, action(view, "Delete Rule"))
        assert not api.rules and titles(view) == []
        recovers(port, service, "list-users", lambda v: titles(v) == ["me@mine.example"] or 1 / 0, "api_token", **key)
        recovers(port, service, "create-user", lambda v: fields(v)["userName"], "api_token", **key)


# Inbound

def test_inbound_domains_and_endpoints(data):
    domains = [{"id": "d1", "domain": "mine.example", "status": "verified", "updatedAt": "2026-01-02T03:04:05Z", "stats": {"totalEmailAddresses": 1}}]
    addresses = [{"id": "e1", "address": "hi@mine.example", "domain": {"name": "mine.example"}, "routing": {"type": "none"}}]
    endpoints, lists = [], {"domains": domains, "email-addresses": addresses}
    lists["endpoints"] = endpoints

    def handler(method, path, query, headers, body):
        assert headers["authorization"] == "Bearer key-1"
        parts = path.removeprefix("/api/v2/").split("/")
        if parts[2:] == ["dns-records"]:
            return 200, {"records": [{"id": "1", "recordType": "TXT", "name": "_x.mine.example", "value": "v=1"},
                                     {"id": "2", "recordType": "MX", "name": "mine.example", "value": "10 mx"}]}
        rows = lists[parts[0]]
        if method == "GET":
            assert parts[0] != "email-addresses" or query["domainId"] == ["d1"]
            return 200, {"data": rows, "pagination": {"limit": 100, "offset": 0, "total": len(rows)}}
        if method == "DELETE":
            rows[:] = [r for r in rows if r["id"] != parts[1]]
            return 200, {"message": "deleted"}
        rows.append({"id": f"new{len(rows)}", "isActive": True, **body})
        return 201, rows[-1]

    service = Service("inbound.new", handler)
    key = {"preferences": {"api_key": "key-1"}}
    with web(service) as (origin, _), Port(BINS, LANE, "inbound", data, host(answers=[NO, YES, YES, YES]), origin) as port:
        session, view = port.open("domains-and-addresses", **key)
        assert titles(view) == ["mine.example"] and "1 email" in shown(view)
        dns = port.act(session, action(view, "View DNS Records"))
        assert titles(dns) == ["_x", "@"]
        port.act(session, action(dns, "Open in Browser"))
        assert opened(port) == ["https://inbound.new/emails/d1"]
        view = port.act(session, dns["root"]["props"]["backActionId"])
        view = port.act(session, action(view, "View Email Addresses"))
        assert titles(view) == ["hi@mine.example"] and "Store in Inbound" in shown(view)
        form = port.act(session, action(view, "Add Email Address"))
        port.act(session, action(form, "Add Email Address"), address="a b", error="before the @")
        view = port.act(session, action(form, "Add Email Address"), address="new")
        assert service.bodies[-2] == {"domainId": "d1", "address": "new@mine.example"} and len(titles(view)) == 2
        view = port.act(session, action(view, "Delete Email Address"))
        assert len(addresses) == 2, "Deleted after a no"
        view = port.act(session, action(view, "Delete Email Address"))
        assert titles(view) == ["new@mine.example"]
        view = port.act(session, view["root"]["props"]["backActionId"])
        form = port.act(session, action(view, "Add Domain"))
        view = port.act(session, action(form, "Add Domain"), domain="Two.Example")
        assert titles(view) == ["mine.example", "two.example"]
        view = port.act(session, action(view, "Delete Domain"))
        assert titles(view) == ["two.example"]

        session, view = port.open("endpoints", **key)
        assert titles(view) == []
        form = port.act(session, action(view, "Create Endpoint"))
        assert "url" in fields(form) and "forwardTo" not in fields(form)
        port.act(session, action(form, "Create Endpoint"), name="Hook", url="nope", timeout="30", retryAttempts="3", error="web address")
        form = port.act(session, fields(form)["type"]["actionId"], value="email_group")
        assert "emails" in fields(form) and "url" not in fields(form)
        values = {"name": "Группа", "emails": "a@b.example, c@d.example", "includeAttachments": True, "senderName": "S"}
        view = port.act(session, action(form, "Create Endpoint"), **values)
        assert endpoints[0]["type"] == "email_group" and endpoints[0]["config"] == {
            "emails": ["a@b.example", "c@d.example"], "senderName": "S", "includeAttachments": True}
        assert titles(view) == ["Группа"] and "Email Group" in shown(view)
        assert titles(port.act(session, action(view, "Delete Endpoint"))) == [] and not endpoints
        recovers(port, service, "domains-and-addresses", lambda v: titles(v) == ["two.example"] or 1 / 0, "api_key", **key)
        recovers(port, service, "endpoints", lambda v: action(v, "Create Endpoint"), "api_key", **key)
    offline(data, "inbound", "endpoints", **key)


def test_inbound_sends_email_once(data):
    def handler(method, path, query, headers, body):
        assert (method, path) == ("POST", "/api/v2/emails") and len(headers["idempotency-key"]) == 32
        return 200, {"id": "mail-1"}

    service = Service("inbound.new", handler)
    key = {"preferences": {"api_key": "key-1"}}
    with web(service) as (origin, _), Port(BINS, LANE, "inbound", data, host(answers=[NO, YES, YES]), origin) as port:
        _, view = port.open("send-email")
        assert action(view, "Open Settings")
        session, view = port.open("send-email", **key)
        values = {"from": "Я <me@mine.example>", "to": "a@b.example, c@d.example", "subject": TEXT, "text": "Hello", "html": "", "bcc": "x@y.example"}
        port.act(session, action(view, "Send Email"), **{**values, "text": ""}, error="text or an HTML body")
        port.act(session, action(view, "Send Email"), **{**values, "to": "someone"}, error="not an email address")
        view = port.act(session, action(view, "Send Email"), **values)
        assert not service.log, "Sent after a no"
        assert "a@b.example, c@d.example and 1 more in copy" in calls(port, ASK)[0]["message"]
        service.fail = [(403, {"error": "Domain not verified"})]
        port.act(session, action(view, "Send Email"), **values, error="Domain not verified")
        view = port.act(session, action(view, "Send Email"), **values)
        assert len(service.log) == 2 and "Email sent" in markdown(view)
        assert service.bodies == [{"from": "Я <me@mine.example>", "to": ["a@b.example", "c@d.example"], "subject": TEXT,
                                   "text": "Hello", "bcc": ["x@y.example"]}]


# MailerSend

def test_mailersend(data):
    tokens = [{"id": "t1", "name": "CI", "status": "unpause", "created_at": "2026-01-02T03:04:05Z", "scopes": ["email_full"], "domain": None}]
    record = {"hostname": "mine.example", "type": "TXT", "value": "v=spf1"}

    def handler(method, path, query, headers, body):
        assert headers["authorization"] == "Bearer tok-1"
        path = path.removeprefix("/v1/")
        if path == "api-quota":
            return 200, {"quota": 1000, "remaining": 990, "reset": "2026-01-02T00:00:00Z"}
        if path == "domains/d1/dns-records":
            return 200, {"data": {"id": "d1", "spf": record, "dkim": None, "inbound_routing": {**record, "type": "MX", "priority": "10"}}}
        if method == "PUT":
            tokens[0].update(body)
            return 200, {"data": tokens[0]}
        page, more = int(query["page"][0]), None
        if path == "domains":
            rows = [{"id": "d1" if page == 1 else "d2", "name": f"page{page}.example", "is_verified": page == 1, "domain_stats": {"sent": 5}}]
            more = "https://api.mailersend.com/v1/domains?page=2" if page == 1 else None
        elif path == "activity/d1":
            assert int(query["date_to"][0]) - int(query["date_from"][0]) == 86400
            kind = query.get("event[]", ["opened"])[0]
            rows = [{"id": "x", "created_at": "2026-01-02T03:04:05Z", "type": kind, "email": {"subject": TEXT, "recipient": {"email": "a@b.example"}}}]
        elif path == "webhooks":
            assert query["domain_id"] == ["d1"]
            rows = [{"id": "w", "url": "https://hook.example", "name": "Hook", "enabled": True, "events": ["activity.sent"], "secret": "sign-1"}]
        elif path == "templates":
            rows = [{"id": "tpl", "name": "Письмо", "image_path": "https://img.example/t.png"}, {"id": "bad", "name": "No picture", "image_path": None}]
        elif path == "token":
            rows = tokens
        else:
            assert path == "users"
            rows = [{"id": "u", "name": "Аня", "last_name": "К", "email": "a@team.example", "2fa": True, "role": "Admin"}]
        return 200, {"data": rows, "links": {"next": more}}

    service = Service("api.mailersend.com", handler)
    key = {"preferences": {"token": "tok-1"}}
    with web(service) as (origin, _), Port(BINS, LANE, "mailersend", data, host(answers=[NO, YES]), origin) as port:
        _, reply = port.open("api-quota", **key)
        assert "990 of 1000" in said(reply)
        service.fail = [(429, {})]
        port.open("api-quota", **key, error="rate limiting")
        port.open("api-quota", error="API token")

        session, view = port.open("domains", **key)
        assert titles(view) == ["page1.example"] and "5 sent" in shown(view)
        view = port.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        assert titles(view) == ["page1.example", "page2.example"] and not view["root"]["props"]["pagination"]["hasMore"]
        port.act(session, action(view, "Open in MailerSend"))
        page = port.act(session, action(view, "View Activity"))
        assert items(page)[0]["subtitle"] == TEXT and "Opened" in shown(items(page))
        page = port.act(session, dropdown(page)["actionId"], value="hard_bounced")
        assert "Hard bounced" in shown(items(page))
        view = port.act(session, page["root"]["props"]["backActionId"])
        page = port.act(session, action(view, "View Webhooks"))
        assert titles(page) == ["Hook"] and "sign-1" not in shown(page)
        view = port.act(session, page["root"]["props"]["backActionId"])
        page = port.act(session, action(view, "View DNS Records"))
        assert titles(page) == ["SPF", "Inbound"] and "priority 10" in shown(page)

        session, view = port.open("templates", **key)
        tiles = items(view, "Grid.Item")
        assert [t["content"] for t in tiles] == ["https://img.example/t.png", "No picture"]
        port.act(session, action(view, "Open in MailerSend", tiles[0]))
        assert opened(port) == ["https://app.mailersend.com/domains/d1", "https://app.mailersend.com/templates/tpl"]

        session, view = port.open("tokens", **key)
        assert items(view)[0]["subtitle"] == "Sending access" and "All domains" in shown(view)
        view = port.act(session, action(view, "Pause Token"))
        assert tokens[0]["status"] == "unpause", "Paused after a no"
        view = port.act(session, action(view, "Pause Token"))
        assert tokens[0]["status"] == "pause" and action(view, "Resume Token")
        view = port.act(session, action(view, "Resume Token"))
        assert tokens[0]["status"] == "unpause"
        form = port.act(session, action(view, "Rename Token"))
        port.act(session, action(form, "Rename"), name="x" * 51, error="1 to 50")
        view = port.act(session, action(form, "Rename"), name="Сервер")
        assert titles(view) == ["Сервер"]

        _, view = port.open("users", **key)
        assert titles(view) == ["Аня К"] and "2FA on" in shown(view)
        recovers(port, service, "domains", lambda v: titles(v) == ["page1.example"] or 1 / 0, "token", **key)
        recovers(port, service, "templates", lambda v: len(items(v, "Grid.Item")) == 2 or 1 / 0, "token", **key)
    offline(data, "mailersend", "users", **key)


if __name__ == "__main__":
    run(globals())
