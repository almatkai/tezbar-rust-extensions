"""Protocol tests for the mail-and-images lane. Run through tools/verify.py."""
import base64
from datetime import datetime, timedelta, timezone
import json
from pathlib import Path
import sys
from urllib.parse import parse_qs

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import FakeTools, MAC, Port, action, items, mac_only, run, titles, web, windows_only  # noqa: E402

BINS = sys.argv[1]
YES, NO = {"response": 1}, {"response": 0}
PNG = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==")
HTML = ("<head><style>p{}</style></head><script>steal()</script><p>Hello <b>Аня</b> \U0001f44b</p>"
        "<img src='https://track.example/p.gif'><p><a href='https://evil.example/x'>https://bank.example</a></p>")


def toast(reply):
    effect = reply["effects"][0]
    return effect["style"], effect["message"] or effect["title"]


def markdown(view):
    return view["root"]["props"]["markdown"]


def calls(port, method):
    return [params for name, params in port.calls if name == method]


def low(headers):
    return {name.lower(): value for name, value in headers.items()}


class Mail:
    """A stand-in for api.mail.tm with one domain and scripted failures."""

    def __init__(self):
        self.accounts, self.tokens, self.mail, self.fail, self.domains = {}, {}, {}, [], ["inbox.example"]
        self.log, self.taken, self.serial = [], set(), 0

    def __call__(self, method, host, path, query, headers, body):
        assert host == "api.mail.tm", host
        self.log.append((method, path))
        if self.fail:
            return self.fail.pop(0)
        if path == "/domains":
            return 200, {"hydra:member": [{"domain": "off.example", "isActive": False, "isPrivate": False}]
                         + [{"domain": d, "isActive": True, "isPrivate": False} for d in self.domains]}
        data = json.loads(body) if body else {}
        if (method, path) == ("POST", "/accounts"):
            if data["address"] in self.taken:
                return 422, {"detail": "used"}
            assert len(data["password"]) == 20
            self.serial += 1
            self.accounts[data["address"]] = {"id": f"acc{self.serial}", **data}
            return 201, {"id": f"acc{self.serial}", "address": data["address"]}
        if (method, path) == ("POST", "/token"):
            account = self.accounts.get(data["address"])
            if not account or account["password"] != data["password"]:
                return 401, {"message": "Invalid credentials."}
            token = f"token-{len(self.log)}"
            self.tokens[token] = data["address"]
            return 200, {"token": token, "id": account["id"]}
        address = self.tokens.get(low(headers).get("authorization", "").removeprefix("Bearer "))
        if address not in self.accounts:
            return 401, {"message": "Expired JWT Token"}
        parts = path.strip("/").split("/")
        if parts[0] == "accounts" and method == "DELETE":
            assert self.accounts[address]["id"] == parts[1]
            del self.accounts[address]
            return 204, ""
        if parts == ["messages"]:
            page = int(parse_qs(query)["page"][0])
            rows = list(self.mail.values())
            return 200, {"hydra:member": rows[(page - 1) * 30:page * 30], "hydra:totalItems": len(rows)}
        message = self.mail.get(parts[1])
        if not message:
            return 404, {}
        if method == "DELETE":
            del self.mail[parts[1]]
            return 204, ""
        if method == "PATCH":
            assert low(headers)["content-type"] == "application/merge-patch+json"
            message.update(data)
            return 200, message
        if parts[2:] == ["download"]:
            return 200, b"From: a@b.c\r\n\r\nraw"
        if parts[2:] == ["attachment", "ATTACH000001"]:
            return 200, b"file body"
        return 200, message

    def add(self, key, subject="Welcome", **more):
        self.mail[key] = {"id": key, "subject": subject, "from": {"name": "Shop", "address": "shop@a.example"},
                          "to": [{"address": "me@inbox.example", "name": ""}], "intro": "Hello there", "seen": False,
                          "createdAt": "2026-01-02T03:04:05+00:00", "html": [HTML], "text": "Hello", **more}


def no_secrets(port, mail, *replies):
    """Neither the password nor a token may reach the app, except by an explicit copy."""
    shown = json.dumps(replies)
    for secret in [*mail.tokens, *(a["password"] for a in mail.accounts.values())]:
        assert secret not in shown, "A secret is visible"


# Mailsy

def test_mailsy_creates_reads_and_deletes(data):
    mail = Mail()
    mail.add("m1")
    answer = [NO, YES]
    effects = {"host.clipboard.write": True, "host.shell.open": True, "host.dialog.confirm": lambda _: answer.pop(0)}
    with web(mail) as (origin, _), Port(BINS, LANE, "mailsy", data, effects, origin) as port:
        session, inbox = port.open("mailsy")
        address = next(iter(mail.accounts))
        assert titles(inbox) == [address, "Welcome"] and address.endswith("@inbox.example"), titles(inbox)
        assert inbox["refreshMs"] is None
        no_secrets(port, mail, inbox)
        port.act(session, action(inbox, "Copy Email"))
        port.act(session, action(inbox, "Copy Password"))
        password = mail.accounts[address]["password"]
        assert calls(port, "host.clipboard.write") == [{"text": address}, {"text": password}], port.calls

        view = port.act(session, action(inbox, "View Message"))
        text = markdown(view)
        assert "Hello Аня \U0001f44b" in text and "steal" not in text and "track.example" not in text, text
        assert "evil\\.example" in text, text
        assert not calls(port, "host.shell.open"), "A link was opened without being asked"
        port.act(session, action(view, "Open Text in Browser"))
        page = Path(calls(port, "host.shell.open")[0]["target"])
        html = page.read_text(encoding="utf-8")
        assert data in page.parents and "<script" not in html and "<img" not in html and "default-src 'none'" in html
        assert "Hello Аня" in html

        inbox = port.act(session, view["root"]["props"]["backActionId"])
        port.act(session, action(inbox, "Delete Message"))
        assert "m1" in mail.mail, "Deleted without a yes"
        inbox = port.act(session, action(inbox, "Delete Message"))
        assert "m1" not in mail.mail and not page.exists() and toast(inbox) == ("success", "Message deleted")
        assert mail.log.count(("DELETE", "/messages/m1")) == 1
        assert "No messages yet" in titles(inbox)
        assert len(mail.accounts) == 1


def test_mailsy_keeps_the_address_and_renews_an_expired_token(data):
    mail = Mail()
    with web(mail) as (origin, _):
        with Port(BINS, LANE, "mailsy", data, {}, origin) as port:
            address = titles(port.open("mailsy")[1])[0]
        mail.tokens.clear()
        with Port(BINS, LANE, "mailsy", data, {}, origin) as port:
            assert titles(port.open("mailsy")[1])[0] == address
        assert mail.log.count(("POST", "/accounts")) == 1 and mail.log.count(("POST", "/token")) == 2, mail.log


def test_mailsy_delete_account_and_log_out(data):
    mail = Mail()
    with web(mail) as (origin, _), Port(BINS, LANE, "mailsy", data, {"host.dialog.confirm": YES}, origin) as port:
        session, view = port.open("mailsy")
        view = port.act(session, action(view, "Delete Account"))
        assert titles(view, "List.EmptyView") == ["Mailbox deleted"] and not mail.accounts, view
        view = port.act(session, action(view, "Create New Address"))
        assert len(mail.accounts) == 1
        view = port.act(session, action(view, "Log Out"))
        assert titles(view, "List.EmptyView") == ["Logged out"] and len(mail.accounts) == 1
        stored = json.loads((data / "mailbox/storage.json").read_text())
        assert stored["account"] is None, stored


def test_mailsy_explains_failures_and_recovers(data):
    mail = Mail()
    mail.domains = []
    with web(mail) as (origin, _), Port(BINS, LANE, "mailsy", data, {"host.dialog.confirm": YES}, origin) as port:
        session, view = port.open("mailsy")
        assert "not offering any address" in markdown(view), view
        assert not mail.accounts
        mail.domains = ["inbox.example"]
        view = port.act(session, action(view, "Refresh"))
        assert len(items(view)) == 2, view
        for answer, words in [((503, "down"), "having problems"), ((429, ""), "rate limiting"), ((200, "not json"), "invalid JSON"),
                              ((200, {"x": 1}), "format"), ((404, ""), "could not find")]:
            mail.fail = [answer]
            broken = port.act(session, action(view, "Refresh"))
            assert words in markdown(broken), (answer, markdown(broken))
            view = port.act(session, action(broken, "Refresh"))
            assert len(items(view)) == 2, view
        mail.add("m1")
        view = port.act(session, action(view, "Refresh"))
        mail.fail = [(500, "")]
        style, text = toast(port.act(session, action(view, "Delete Message")))
        assert style == "failure" and "HTTP 500" in text and "m1" in mail.mail, text
        mail.accounts.clear()
        view = port.act(session, action(view, "Refresh"))
        assert "no longer exists" in markdown(view), view
        view = port.act(session, action(view, "Create New Address"))
        assert titles(view) == [next(iter(mail.accounts)), "Welcome"], view


# TempMail

def test_tempmail_reads_saves_and_downloads(data):
    mail = Mail()
    mail.add("m1", attachments=[{"id": "ATTACH000001", "filename": "..\\..\\чек.pdf", "contentType": "application/pdf", "size": 2}])
    folder = data / "Downloads"
    folder.mkdir()
    effects = {"host.shell.open": True, "host.shell.reveal": True, "host.clipboard.write": True, "host.dialog.confirm": YES}
    env = {"TEZBAR_PORT_DOWNLOADS": str(folder)}
    with web(mail) as (origin, _), Port(BINS, LANE, "tempmail", data / "store", effects, origin, env) as port:
        session, inbox = port.open("tempmail")
        address = next(iter(mail.accounts))
        assert titles(inbox) == [address, "Get a new address", "Welcome", "Mail.tm"], titles(inbox)
        assert inbox["refreshMs"] == 10000 and "Unread" in json.dumps(items(inbox)[2])
        port.act(session, action(inbox, "Copy Email Address"))
        assert calls(port, "host.clipboard.write") == [{"text": address}]
        port.act(session, action(inbox, "Open in Mail App"))
        assert Path(calls(port, "host.shell.open")[0]["target"]).read_bytes().endswith(b"raw")
        assert toast(port.act(session, action(inbox, "Download Email"))) == ("success", "Saved message-m1.eml to Downloads")
        port.act(session, action(inbox, "Download Email"))
        assert (folder / "message-m1 (1).eml").exists(), "An existing file was replaced"

        view = port.act(session, action(inbox, "View Email"))
        assert mail.mail["m1"]["seen"] is True and view["refreshMs"] is None
        assert "track.example" not in json.dumps(view) and "steal" not in json.dumps(view)
        no_secrets(port, mail, inbox, view)
        assert port.refresh(session)["mode"] == "unchanged", "The open message was replaced by the inbox"
        port.act(session, action(view, "Download чек.pdf"))
        assert (folder / "чек.pdf").read_bytes() == b"file body"
        assert calls(port, "host.shell.reveal")[-1] == {"path": str(folder / "чек.pdf")}
        port.act(session, action(view, "Copy Sender Address"))
        assert calls(port, "host.clipboard.write")[-1] == {"text": "shop@a.example"}
        port.act(session, action(view, "Open Text in Browser"))
        assert "<script" not in Path(calls(port, "host.shell.open")[-1]["target"]).read_text(encoding="utf-8")
        inbox = port.act(session, action(view, "Delete Email"))
        assert not mail.mail and "No messages yet" in titles(inbox)


def test_tempmail_polls_quietly(data):
    mail = Mail()
    with web(mail) as (origin, _), Port(BINS, LANE, "tempmail", data, {}, origin) as port:
        session, _ = port.open("tempmail")
        assert port.refresh(session)["mode"] == "unchanged"
        mail.fail = [(503, "")]
        assert port.refresh(session)["mode"] == "unchanged"
        mail.add("m1", "Fresh")
        assert "Fresh" in titles(port.refresh(session))
        for number in range(130):
            mail.add(f"x{number}")
        assert len(titles(port.refresh(session))) == 103


def test_tempmail_new_addresses(data):
    mail = Mail()
    mail.taken.add("jane@inbox.example")
    answer = [NO, YES, YES, YES]
    effects = {"host.dialog.confirm": lambda _: answer.pop(0)}
    with web(mail) as (origin, _), Port(BINS, LANE, "tempmail", data, effects, origin) as port:
        session, inbox = port.open("tempmail")
        first = next(iter(mail.accounts))
        port.act(session, action(inbox, "New Random Address"))
        assert list(mail.accounts) == [first], "Replaced without a yes"
        inbox = port.act(session, action(inbox, "New Random Address"))
        second, = mail.accounts
        assert second != first and titles(inbox)[0] == second, "The old mailbox must be deleted"

        inbox = port.act(session, action(inbox, "Set Expiry: 1 hour"))
        assert "Expires after 1 hour unused" in json.dumps(items(inbox)[0])
        form = port.act(session, action(inbox, "New Custom Address"))
        create = action(form, "Create Address")
        for name, words in [("", "Enter"), ("a b", "spaces"), ("имя", "Latin")]:
            reply = port.act(session, create, username=name, domain="inbox.example", expiresNever=True)
            assert reply["mode"] == "no-view" and words in toast(reply)[1], reply
        reply = port.act(session, create, username="jane", domain="other.example", expiresNever=True)
        assert "Choose a domain" in toast(reply)[1]
        reply = port.act(session, create, username="jane", domain="inbox.example", expiresNever=True)
        assert "taken" in toast(reply)[1] and list(mail.accounts) == [second], reply
        inbox = port.act(session, create, username="Jane.Doe", domain="inbox.example", expiresNever=True)
        assert list(mail.accounts) == ["jane.doe@inbox.example"] and titles(inbox)[0] == "jane.doe@inbox.example"
        assert "Never expires" in json.dumps(items(inbox)[0])


def test_tempmail_renews_an_expired_address(data):
    mail = Mail()
    with web(mail) as (origin, _), Port(BINS, LANE, "tempmail", data, {}, origin) as port:
        session, inbox = port.open("tempmail")
        old = titles(inbox)[0]
        port.act(session, action(inbox, "Set Expiry: 5 minutes"))
        path = data / "mailbox/storage.json"
        store = json.loads(path.read_text(encoding="utf-8"))
        store["lastActive"] = (datetime.now(timezone.utc) - timedelta(minutes=6)).isoformat()
        path.write_text(json.dumps(store), encoding="utf-8")
        mail.domains = []
        _, view = port.open("tempmail")
        assert "not offering any address" in markdown(view) and list(mail.accounts) == [old], "The old address was lost"
        mail.domains = ["inbox.example"]
        _, inbox = port.open("tempmail")
        assert titles(inbox)[0] != old and list(mail.accounts) == [titles(inbox)[0]]
        assert "expired" in toast(inbox)[1]


def test_tempmail_recovers_after_failure(data):
    mail = Mail()
    mail.fail = [(500, "")]
    with web(mail) as (origin, _), Port(BINS, LANE, "tempmail", data, {}, origin) as port:
        session, view = port.open("tempmail")
        assert "Could not create" in markdown(view) and not mail.accounts
        view = port.act(session, action(view, "Refresh"))
        assert len(items(view)) == 4, view


def test_tempmail_reset(data):
    mail = Mail()
    answer = [NO, YES, YES]
    with web(mail) as (origin, _):
        with Port(BINS, LANE, "tempmail", data, {"host.dialog.confirm": lambda _: answer.pop(0)}, origin) as port:
            port.open("tempmail")
            session, view = port.open("reset")
            port.act(session, action(view, "Reset"))
            assert len(mail.accounts) == 1
            view = port.act(session, action(view, "Reset"))
            assert titles(view, "List.EmptyView") == ["TempMail was reset"] and not mail.accounts
            path = data / "mailbox/storage.json"
            assert json.loads(path.read_text()) == {}
            path.write_text("{broken", encoding="utf-8")
            _, view = port.open("tempmail")
            assert "could not be read" in markdown(view), view
            session, view = port.open("reset")
            port.act(session, action(view, "Reset"))
            assert len(items(port.open("tempmail")[1])) == 4


# Google Lens

class Capture(Port):
    """The app also announces that it can capture a part of the screen."""

    def request(self, method, *, error=None, **params):
        if method == "initialize":
            params["hostFeatures"] = ["screen.capture.targets.v1"]
        return super().request(method, error=error, **params)


LENS = "search-image-with-google-lens"
LENS_URL = "https://lens.google.com/uploadbyurl?url=https%3A%2F%2Fgoogle-lens.yencheng.dev%2Fimage%2Fab12.png"


def test_google_lens_uploads_the_selected_picture_after_a_yes(data):
    picture = data / "кот.png"
    picture.write_bytes(PNG)
    answer = [NO, YES]
    effects = {"host.selection.read": [str(picture)], "host.dialog.confirm": lambda _: answer.pop(0), "host.shell.open": True}
    with web(lambda *_: (200, {"filename": "ab12.png"})) as (origin, seen):
        with Port(BINS, LANE, "google-lens", data / "store", effects, origin) as port:
            assert port.open(LENS)[1]["message"] == "Nothing was uploaded" and not seen
            # A selected file is confirmed by name even when the alert is off.
            _, reply = port.open(LENS, preferences={"turnOffUploadAlert": True})
            assert reply["message"] == "Opening Google Lens", reply
            asked = calls(port, "host.dialog.confirm")
            assert len(asked) == 2 and "кот.png" in asked[1]["title"] and "leaves your computer" in asked[1]["detail"]
            assert calls(port, "host.shell.open") == [{"target": LENS_URL}], port.calls
        (method, host, path, _, _, body), = seen
        assert (method, host, path) == ("POST", "google-lens.yencheng.dev", "/upload-image")
        assert PNG in body and b'name="image"' in body and b"Content-Type: image/png" in body


@mac_only
def test_mac_google_lens_screenshot(data):
    tools = FakeTools(data, screencapture="")  # Escape leaves no file.
    effects = {"host.selection.read": [str(data / "notes.txt")], "host.dialog.confirm": YES, "host.shell.open": True}
    with web(lambda *_: (200, {"filename": "ab12.png"})) as (origin, seen):
        with Port(BINS, LANE, "google-lens", data / "store", effects, origin, env=tools.env) as port:
            assert port.open(LENS)[1]["message"] == "Screenshot cancelled" and not seen
            tools.put("screencapture", f"open(sys.argv[-1], 'wb').write({PNG!r})")
            assert port.open(LENS)[1]["message"] == "Opening Google Lens"
            assert PNG in seen[0][5] and tools.calls()[1][1] == "-i", tools.calls()
            assert not Path(tools.calls()[1][-1]).exists(), "the picture must not stay behind"
            port.open(LENS, preferences={"turnOffUploadAlert": True})
            assert len(calls(port, "host.dialog.confirm")) == 2, "The alert is turned off"


@windows_only
def test_google_lens_screenshot(data):
    image = {"displayId": "0", "mimeType": "image/png", "data": base64.b64encode(PNG).decode(), "width": 1, "height": 1}
    shots = [{"status": "cancelled", "images": []}, {"status": "captured", "images": [image]}, {"status": "captured", "images": [image]}]
    effects = {"host.selection.read": [str(data / "notes.txt")], "host.dialog.confirm": YES, "host.shell.open": True,
               "host.screen.capture": lambda _: shots.pop(0)}
    with web(lambda *_: (200, {"filename": "ab12.png"})) as (origin, seen):
        with Capture(BINS, LANE, "google-lens", data, effects, origin) as port:
            assert port.open(LENS)[1]["message"] == "Screenshot cancelled" and not seen
            assert port.open(LENS)[1]["message"] == "Opening Google Lens"
            assert calls(port, "host.screen.capture")[1]["target"] == "interactive-region"
            assert PNG in seen[0][5]
            port.open(LENS, preferences={"turnOffUploadAlert": True})
            assert len(calls(port, "host.dialog.confirm")) == 2, "The alert is turned off"


def test_google_lens_failures_and_recovery(data):
    picture = data / "a.jpg"
    picture.write_bytes(PNG)
    effects = {"host.selection.read": [str(picture)], "host.dialog.confirm": YES, "host.shell.open": True}
    answers = [(503, "down"), (200, "not json"), (200, {"filename": "../x"}), (413, ""), (200, {"filename": "ab12.png"})]
    with web(lambda *_: answers.pop(0)) as (origin, _):
        with Port(BINS, LANE, "google-lens", data / "store", effects, origin) as port:
            for words in ["HTTP 503", "invalid JSON", "did not return", "too large"]:
                port.open(LENS, error=words)
            assert not calls(port, "host.shell.open")
            assert port.open(LENS)[1]["message"] == "Opening Google Lens"
            problem = "tool could not be started" if MAC else "cannot capture a part of the screen"
            port.effects["host.selection.read"] = []
            port.open(LENS, error=problem)
            port.effects["host.selection.read"] = RuntimeError("no file manager")
            port.open(LENS, error=problem)


# YouTube Companion

def test_youtube_companion(data):
    copied = ["https://www.youtube.com/watch?v=abc&list=PL1&index=2&t=9s"]
    effects = {"host.clipboard.read": lambda _: copied[0], "host.shell.open": True}
    with Port(BINS, LANE, "youtube-companion", data, effects) as port:
        opened = lambda: calls(port, "host.shell.open")[-1]["target"]  # noqa: E731
        assert port.open("play-without-playlist")[1]["mode"] == "no-view"
        assert opened() == "https://www.youtube.com/watch?v=abc&t=9s"
        copied[0] = "кофе & lo-fi \U0001f3b5"
        port.open("search-with-youtube")
        assert opened() == "https://www.youtube.com/results?search_query=%D0%BA%D0%BE%D1%84%D0%B5+%26+lo-fi+%F0%9F%8E%B5"
        port.open("open-subscriptions")
        assert opened() == "https://www.youtube.com/feed/subscriptions"
        port.open("play-without-playlist", error="not a link")
        copied[0] = "https://example.com/watch?v=1"
        port.open("play-without-playlist", error="not a YouTube video")
        for empty in ["", " \n", None]:
            copied[0] = empty
            port.open("search-with-youtube", error="clipboard has no text")
            port.open("play-without-playlist", error="clipboard has no text")
        assert len(calls(port, "host.shell.open")) == 3


# Imgur

class Imgur:
    def __init__(self):
        self.fail, self.count = {}, 0

    def __call__(self, method, host, path, query, headers, body):
        if host == "i.imgur.com":
            return self.fail.pop(path, (200, PNG, {"Content-Type": "image/png"}))
        assert host == "api.imgur.com" and low(headers)["authorization"].startswith("Client-ID "), (host, headers)
        if path == "/3/album":
            return self.fail.pop(path, (200, {"success": True, "data": {"id": "alb1", "deletehash": "albdel"}}))
        if path == "/3/upload":
            self.count += 1
            key = f"img{self.count}"
            return self.fail.pop(self.count, (200, {"success": True, "data": {
                "id": key, "deletehash": f"del{self.count}", "link": f"https://i.imgur.com/{key}.png", "type": "image/png",
                "width": 1, "height": 1, "size": len(PNG), "datetime": 1767323045}}))
        assert method == "DELETE" and path.startswith("/3/image/"), path
        return self.fail.pop(path, (200, {"success": True, "data": True}))


def pictures(data, count):
    paths = []
    for index in range(count):
        path = data / f"фото{index + 1}.png"
        path.write_bytes(PNG)
        paths.append(str(path))
    return paths


def test_imgur_uploads_one_file_after_a_yes(data):
    picture, = pictures(data, 1)
    service, answer = Imgur(), [NO, YES]
    effects = {"host.selection.read": [picture, str(data / "notes.txt")], "host.dialog.confirm": lambda _: answer.pop(0),
               "host.clipboard.write": True, "host.shell.open": True}
    with web(service) as (origin, seen), Port(BINS, LANE, "imgur", data / "store", effects, origin) as port:
        session, form = port.open("index")
        assert items(form, "Form.FilePicker")[0]["defaultValue"] == [picture], form
        send = action(form, "Upload")
        reply = port.act(session, send, albumName="", media=[picture])
        assert reply["mode"] == "no-view" and not seen, "Uploaded without a yes"
        view = port.act(session, send, albumName="", media=[picture])
        question = calls(port, "host.dialog.confirm")[1]
        assert "leave your computer" in question["detail"] and "фото1.png" in question["detail"], question
        assert [s[2] for s in seen] == ["/3/upload"] and low(seen[0][4])["authorization"] == "Client-ID aee191b1f4042c1"
        assert PNG in seen[0][5] and b'name="image"' in seen[0][5]
        assert "https://i.imgur.com/img1.png" in markdown(view) and "del1" not in json.dumps(view)
        assert calls(port, "host.clipboard.write") == [{"text": "https://i.imgur.com/img1.png"}]
        port.act(session, action(view, "Copy Delete Link"))
        assert calls(port, "host.clipboard.write")[-1] == {"text": "https://imgur.com/delete/del1"}
        port.act(session, action(view, "Open in Browser"))
        assert calls(port, "host.shell.open") == [{"target": "https://i.imgur.com/img1.png"}]


def test_imgur_album_and_partial_failure(data):
    paths = pictures(data, 3)
    service = Imgur()
    service.fail[3] = (400, {"success": False, "data": {"error": "File is over the size limit"}})
    effects = {"host.selection.read": [], "host.dialog.confirm": YES, "host.clipboard.write": True}
    with web(service) as (origin, seen), Port(BINS, LANE, "imgur", data / "store", effects, origin) as port:
        session, form = port.open("index")
        view = port.act(session, action(form, "Upload"), albumName="Отпуск", media=paths)
        assert "2 of 3 files uploaded" in markdown(view) and "File is over the size limit" in markdown(view), markdown(view)
        assert calls(port, "host.clipboard.write") == [{"text": "https://imgur.com/a/alb1"}]
        assert parse_qs(seen[0][5].decode())["title"] == ["Отпуск"] and b"albdel" in seen[1][5]
        _, grid = port.open("view-images")
        assert titles(grid, "Grid.Item") == ["фото2.png", "фото1.png"], titles(grid, "Grid.Item")


def test_imgur_explains_failures_and_recovers(data):
    picture, = pictures(data, 1)
    service = Imgur()
    service.fail = {1: (503, "down"), 2: (429, ""), 3: (403, {}), 4: (200, "not json"), 5: (200, {"success": True, "data": {}})}
    effects = {"host.selection.read": RuntimeError("none"), "host.dialog.confirm": YES, "host.clipboard.write": True, "host.settings.open": True}
    with web(service) as (origin, seen), Port(BINS, LANE, "imgur", data / "store", effects, origin) as port:
        session, form = port.open("index")
        send = action(form, "Upload")
        for media, words in [([], "Choose at least one"), ([str(data / "a.txt")], "does not accept"), ([str(data / "gone.png")], "could not be read")]:
            style, text = toast(port.act(session, send, albumName="", media=media))
            assert style == "failure" and words in text, text
        assert not seen and not calls(port, "host.dialog.confirm")
        for words in ["HTTP 503", "limit is reached", "refused the Client ID", "invalid JSON", "does not know"]:
            reply = port.act(session, send, albumName="", media=[picture])
            assert reply["mode"] == "no-view" and words in toast(reply)[1], reply
        assert "# Uploaded" in markdown(port.act(session, send, albumName="", media=[picture]))
        session, view = port.open("index", preferences={"clientID": ""})
        assert "Client ID" in markdown(view)
        port.act(session, action(view, "Open Settings"))
        assert calls(port, "host.settings.open")


def test_imgur_history(data):
    row = lambda n: {"id": f"i{n}", "title": f"file {n}.png", "type": "image/png", "size": 2048, "width": 3, "height": 4,  # noqa: E731
                     "datetime": 1767323045, "deletehash": f"d{n}", "link": f"https://i.imgur.com/i{n}.png", "album": None}
    path = data / "store/uploads/storage.json"
    path.parent.mkdir(parents=True)
    path.write_text(json.dumps({"history": [row(n) for n in range(150)]}), encoding="utf-8")
    folder = data / "Downloads"
    folder.mkdir()
    service, answer = Imgur(), [NO, YES, YES]
    effects = {"host.dialog.confirm": lambda _: answer.pop(0), "host.shell.reveal": True, "host.clipboard.write": True}
    with web(service) as (origin, seen):
        with Port(BINS, LANE, "imgur", data / "store", effects, origin, {"TEZBAR_PORT_DOWNLOADS": str(folder)}) as port:
            session, grid = port.open("view-images")
            assert len(titles(grid, "Grid.Item")) == 100 and grid["root"]["props"]["pagination"]["hasMore"] is True
            grid = port.request("session.call", sessionId=session, operation="extension:load-more", payload={})
            assert len(titles(grid, "Grid.Item")) == 150 and grid["root"]["props"]["pagination"]["hasMore"] is False
            assert titles(port.search(session, "нет такого"), "Grid.EmptyView") == ["Nothing found"]
            grid = port.search(session, "FILE 149")
            assert titles(grid, "Grid.Item") == ["file 149.png"]
            view = port.act(session, action(grid, "Details"))
            assert "2.0 KB" in json.dumps(view) and "3 x 4" in json.dumps(view)
            saved = port.act(session, action(view, "Download"))
            assert toast(saved) == ("success", "Saved file 149.png to Downloads") and (folder / "file 149.png").read_bytes() == PNG
            service.fail["/i149.png"] = (302, "", {"Location": "https://i.imgur.com/removed.png"})
            assert "no longer has" in toast(port.act(session, action(view, "Download")))[1]
            port.act(session, action(view, "Copy Delete Link"))
            assert calls(port, "host.clipboard.write") == [{"text": "https://imgur.com/delete/d149"}]
            port.act(session, action(view, "Delete from Imgur"))
            assert not [s for s in seen if s[0] == "DELETE"], "Deleted without a yes"
            service.fail["/3/image/d149"] = (500, "")
            assert "was not deleted" in toast(port.act(session, action(view, "Delete from Imgur")))[1]
            port.act(session, action(view, "Delete from Imgur"))
            assert [s[2] for s in seen if s[0] == "DELETE"] == ["/3/image/d149"] * 2
            stored = json.loads(path.read_text(encoding="utf-8"))["history"]
            assert len(stored) == 149 and "i149" not in {r["id"] for r in stored}


def test_imgur_history_empty_and_damaged(data):
    with Port(BINS, LANE, "imgur", data, {}) as port:
        assert titles(port.open("view-images")[1], "Grid.EmptyView") == ["No uploads yet"]
        path = data / "uploads/storage.json"
        path.parent.mkdir()
        path.write_text("{broken", encoding="utf-8")
        session, view = port.open("view-images")
        assert titles(view, "Grid.EmptyView") == ["Could not open the history"]
        path.write_text("{}", encoding="utf-8")
        assert titles(port.act(session, action(view, "Refresh")), "Grid.EmptyView") == ["No uploads yet"]


if __name__ == "__main__":
    run(globals())
