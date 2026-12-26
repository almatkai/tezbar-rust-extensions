"""Protocol tests for the media-05 lane. Run through tools/verify.py.

Every service is a local server with made-up data, and the Apple TV is the one of `apple_tv.py`,
which listens on the loopback address. Folders are temporary, and so is the home folder.
"""
import base64
from contextlib import contextmanager
import json
import os
from pathlib import Path
import sys
import time
from urllib.parse import parse_qsl, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(LANE.parent / "tools"), str(LANE / "tests")]
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402
from apple_tv import DOWN, HOME, LEFT, MENU, RIGHT, SELECT, UP, AppleTv  # noqa: E402

BINS = sys.argv[1]
WORKING = {method: True for method in (
    "host.shell.open", "host.shell.openWithApp", "host.clipboard.write", "host.settings.open", "host.tray.set", "host.tray.remove")}


# --- helpers ----------------------------------------------------------------------------------

class Host(Port):
    """Remembers what each session shows. The ids of actions hold for one drawing only, so the
    helpers below look them up there, like a person who clicks on what is on screen now."""

    def request(self, method, *, error=None, **params):
        if error is None or method != "session.call":
            reply = super().request(method, error=error, **params)
        else:
            # A failed action may draw the screen again, for example with the error at its field.
            reply = super().request(method, **params)
            notices = [effect["title"] for effect in reply.get("effects") or [] if effect.get("style") == "failure"]
            assert any(error in notice for notice in notices), (error, reply.get("effects"))
        self.replies.append(reply)
        if isinstance(reply, dict) and "root" in reply:
            self.shows[params["sessionId"]] = reply
        return reply


class Site:
    """Canned answers by "METHOD host/path". An answer is JSON data, a finished (status, body), or
    a function of (query, body, headers) that returns one of these."""

    def __init__(self, table=None):
        self.table, self.down, self.calls = table or {}, None, []

    def __call__(self, method, host, path, query, headers, body):
        key = f"{method} {host}{unquote(path)}"
        query = dict(parse_qsl(query, keep_blank_values=True))
        headers = {name.lower(): value for name, value in headers.items()}
        try:
            sent = json.loads(body) if body else None
        except ValueError:
            sent = body.decode("utf-8", "replace")
        self.calls.append((key, query, sent, headers))
        if self.down:
            return self.down
        answer = self.table.get(key)
        if callable(answer):
            answer = answer(query, sent, headers)
        if answer is None:
            return 404, {"message": f"no {key}"}
        return answer if isinstance(answer, tuple) else (200, answer)

    def sent(self, start):
        return [call for call in self.calls if call[0].startswith(start)]


@contextmanager
def start(slug, data, site=None, effects=None, env=None, secrets=()):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret may be
    in a view, in a host call or readable in a file."""
    data = Path(data).resolve()
    home, programs = data / "home", data / "bin"
    for folder in (home, programs):
        folder.mkdir(parents=True, exist_ok=True)
    with web(site or Site()) as (origin, _):
        port = Host(BINS, LANE, slug, data / "store", dict(WORKING))
        port.say, port.replies, port.shows = {"response": 1}, [], {}
        port.effects |= {
            "host.dialog.confirm": lambda _: dict(port.say),
            "host.background.retain": lambda params: {"retained": True, "key": params["key"]}, "host.background.release": {"released": True},
            **(effects or {})}
        port.env = {name: os.environ[name] for name in ("SYSTEMROOT", "WINDIR", "TEMP", "TMP", "TMPDIR") if name in os.environ}
        port.env |= {"PATH": str(programs), "HOME": str(home), "USERPROFILE": str(home), "TEZBAR_PORT_FIXTURE_ORIGIN": origin, **(env or {})}
        with port:
            yield port
        shown = json.dumps([port.replies, port.calls], ensure_ascii=False)
        for secret in secrets:
            assert secret not in shown, f"{secret} was shown"
    for file in (data / "store").rglob("*"):
        if file.is_file():
            for secret in secrets:
                assert secret.encode() not in file.read_bytes(), f"{secret} is readable in {file.name}"


def called(port, method):
    return [params for name, params in port.calls if name == method]


def copied(port):
    return called(port, "host.clipboard.write")[-1]["text"]


def opened(port):
    return called(port, "host.shell.open")[-1]["target"]


def asked(port):
    """The questions so far."""
    return called(port, "host.dialog.confirm")


def item(view, title, kind="List.Item"):
    found = [row for row in items(view, kind) if row["title"] == title]
    assert found, f"No row {title!r} in {titles(view, kind)}"
    return found[0]


def cell(view, title):
    return item(view, title, "Grid.Item")


def side(view, title):
    """The texts at the right edge of a row."""
    return [one["text"] if "text" in one else one["tag"]["value"] for one in item(view, title)["accessories"]]


def do(port, session, title, row=None, /, error=None, **values):
    view = port.shows[session]
    at = None
    if row:
        at = next((one for kind in ("List.Item", "Grid.Item") for one in items(view, kind) if one["title"] == row), None)
        assert at, f"No row {row!r} in {titles(view) + titles(view, 'Grid.Item')}"
    return port.act(session, action(view, title, at), error=error, **values)


def offers(port, session, row=None):
    view = port.shows[session]
    return [one["title"] for one in view["actions"] if row is None or one["id"] in item(view, row)["actionIds"]]


def said(reply):
    """The notice that came with a reply."""
    return reply["effects"][0]["title"]


def fields(port, session):
    return {node["props"]["id"]: node for node in nodes(port.shows[session]["root"]) if node["type"].startswith("Form.") and node["props"].get("id")}


def submit(port, session, title, /, error=None, **values):
    """Sends all fields of the form, as the app does."""
    now = {name: node["props"].get("value", node["props"].get("defaultValue")) for name, node in fields(port, session).items()}
    unknown = set(values) - set(now)
    assert not unknown, f"no such field: {unknown} in {list(now)}"
    return do(port, session, title, error=error, **{**now, **values})


def wrong(port, session):
    """The fields with an error."""
    return {name: node["props"]["error"] for name, node in fields(port, session).items() if node["props"].get("error")}


def choices(port, session, field):
    return [node["props"]["value"] for node in fields(port, session)[field]["children"]]


def change(port, session, field, value):
    """Changes a form field that answers at once."""
    return port.act(session, fields(port, session)[field]["props"]["actionId"], value=value)


def choose(port, session, value):
    """Uses the menu beside the search field."""
    menu = port.shows[session]["root"]["props"]["searchBarAccessory"]
    values = [node["props"]["value"] for node in nodes(menu) if node["type"] == "List.Dropdown.Item"]
    assert value in values, (value, values)
    return port.act(session, menu["props"]["actionId"], value=value)


def back(port, session):
    return port.act(session, port.shows[session]["root"]["props"]["backActionId"])


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def empty(view):
    found = items(view, "List.EmptyView")[0]
    return found["title"], found["description"]


def page(view):
    return view["root"]["props"]["markdown"].replace("\\", "")


def facts(root):
    """The labels at the side of a Detail or of a row."""
    return {node["props"]["title"]: node["props"]["text"] for node in nodes(root) if node["type"].endswith((".Label", ".Link"))}


def row_facts(view, title):
    return facts(next(node for node in nodes(view["root"]) if node["type"] == "List.Item" and node["props"]["title"] == title))


def until(port, session, condition, what):
    """Serves the calls of work in the background until something happened."""
    for _ in range(300):
        if condition():
            return
        port.refresh(session)
        time.sleep(0.05)
    raise AssertionError(f"{what} did not happen")


def menu(port):
    return called(port, "host.tray.set")[-1]


def lines(port):
    return [row["title"] for row in menu(port)["items"] if row.get("kind") != "separator"]


def click(port, *path):
    """Chooses an entry of the menu by the titles that lead to it."""
    rows, found = menu(port)["items"], None
    for title in path:
        found = next((row for row in rows if row["title"] == title), None)
        assert found, f"No {title!r} in {[row['title'] for row in rows]}"
        rows = found.get("items", [])
    port.request("background.event", resourceId=menu(port)["resourceId"], actionId=found["id"])


LONG = "Очень длинный текст 🙂 " * 400


# --- Tautulli ---------------------------------------------------------------------------------

TAUTULLI = {"tautulliUrl": "http://192.168.0.9:8181/", "apiKey": "taut-secret"}
STREAM = {
    "session_key": "7", "user": "Аня 🙂", "full_title": "Сериал - Пилот", "media_type": "episode", "parent_media_index": "1", "media_index": "2",
    "view_offset": "65000", "duration": "3600000", "state": "playing", "stream_bitrate": "20450", "stream_video_decision": "transcode", "transcode_speed": "1.5", "throttled": "0",
    "video_codec": "hevc", "transcode_hw_decoding": 1, "video_full_resolution": "4k", "video_dynamic_range": "HDR", "stream_video_codec": "h264", "transcode_hw_encoding": 0,
    "stream_video_full_resolution": "1080p", "stream_video_dynamic_range": "SDR", "audio_codec": "truehd", "audio_channel_layout": "7.1", "stream_audio_decision": "copy",
    "container": "mkv", "stream_container": "mp4", "secure": "1", "platform": "chrome", "product": "plex web", "location": "wan", "ip_address_public": "203.0.113.5",
    "rating_key": "42", "thumb": "/library/metadata/42/thumb/1", "user_thumb": "https://plex.example/u.png",
}


class Tautulli(Site):
    def __init__(self):
        super().__init__({"POST 192.168.0.9/api/v2": self.answer})
        self.sessions, self.forms = [STREAM], []

    def answer(self, query, body, headers):
        form = dict(parse_qsl(body))
        self.forms.append(form)
        assert not query, "The key belongs in the body"
        if form["apikey"] != "taut-secret":
            return {"response": {"result": "error", "message": "Invalid apikey", "data": {}}}
        if form["cmd"] == "pms_image_proxy":
            return 200, b"\x89PNG-picture", {"Content-Type": "image/png"}
        data = {"get_activity": {"sessions": self.sessions}, "get_server_info": {"pms_identifier": "abc123"}}[form["cmd"]]
        return {"response": {"result": "success", "message": None, "data": data}}


def test_tautulli_streams(data):
    site = Tautulli()
    with start("tautulli", data, site, secrets=["taut-secret"]) as p:
        s, view = p.open("view-tautulli-streams", preferences=TAUTULLI)
        assert titles(view) == ["Аня 🙂"] and side(view, "Аня 🙂") == ["Transcode"]
        about = row_facts(view, "Аня 🙂")
        assert (about["Title"], about["Episode"], about["Progress"], about["Stream bitrate"]) == ("Сериал - Пилот", "S1 • E2", "00:01:05 / 01:00:00", "20.4 mbps"), about
        assert (about["Stream type"], about["Video"], about["Audio"]) == ("Transcode (1.5x)", "HEVC (hw) 4k HDR → H264 (cpu) 1080p SDR", "Direct Stream (TRUEHD 7.1)"), about
        assert about["Location"] == "🔒 WAN: 203.0.113.5" and about["Product"] == "Plex Web"
        do(p, s, "Open Tautulli", "Аня 🙂")
        assert opened(p) == "http://192.168.0.9:8181/"
        do(p, s, "Open in Plex", "Аня 🙂")
        assert opened(p).startswith("https://app.plex.tv/desktop/") and opened(p).endswith("metadata%2F42")
        do(p, s, "Copy IP Address", "Аня 🙂")
        assert copied(p) == "203.0.113.5"
        do(p, s, "Copy Title", "Аня 🙂")
        assert copied(p) == "Сериал - Пилот"
        view = do(p, s, "Show Artwork", "Аня 🙂")
        assert "data:image/png;base64," + base64.b64encode(b"\x89PNG-picture").decode() in page(view)
        assert site.forms[-1]["img"] == STREAM["thumb"]
        back(p, s)
        # The list follows the server, and the server is asked for its name only once.
        site.sessions = [{**STREAM, "session_key": "8", "user": "Борис", "stream_video_decision": "copy", "thumb": "", "media_type": "movie"}]
        view = p.refresh(s)
        assert titles(view) == ["Борис"] and side(view, "Борис") == ["Direct Stream"] and "Show Artwork" not in offers(p, s) and "Video" not in row_facts(view, "Борис")
        assert [form["cmd"] for form in site.forms].count("get_server_info") == 1
        assert empty(p.search(s, "аня"))[0] == "No Results"
        assert titles(p.search(s, "БОРИС")) == ["Борис"]
        p.search(s, "")
        site.sessions = []
        assert empty(p.refresh(s))[0] == "Nobody Is Watching"


def test_tautulli_trouble(data):
    site = Tautulli()
    with start("tautulli", data, site, secrets=["taut-secret", "bad-key-1"]) as p:
        s, view = p.open("view-tautulli-streams")
        assert empty(view)[0] == "Tautulli Is Not Set Up" and "Open Settings" in offers(p, s) and not site.calls
        _, view = p.open("view-tautulli-streams", preferences={**TAUTULLI, "tautulliUrl": "192.168.0.9"})
        assert empty(view)[0] == "Check the Tautulli Address" and not site.calls
        s, view = p.open("view-tautulli-streams", preferences={**TAUTULLI, "apiKey": "bad-key-1"})
        assert empty(view) == ("Tautulli Refused", "Tautulli says: Invalid apikey") and "Open Settings" in offers(p, s)
        do(p, s, "Open Settings")
        assert called(p, "host.settings.open")
        for down, title in [((503, "<html>taut-secret"), "Service Trouble"), ((429, ""), "Too Many Requests"), ((200, "<html>"), "Unreadable Answer"), ((200, "[]"), "Unreadable Answer"), ((200, '{"response": 5}'), "Unreadable Answer"), ((302, "", {"Location": "http://evil.example/"}), "Moved")]:
            site.down = down
            s, view = p.open("view-tautulli-streams", preferences=TAUTULLI)
            assert empty(view)[0] == title, (down, empty(view))
        assert not site.sent("POST evil") and not site.sent("GET evil")
        site.down = None
        assert titles(do(p, s, "Refresh")) == ["Аня 🙂"]
        # One missed update does not take the list away.
        site.down = (500, "")
        assert p.refresh(s)["mode"] == "unchanged"
        site.down, site.sessions = None, [{"user": 5, "full_title": LONG, "view_offset": None}, "junk", None, {}]
        assert len(titles(p.refresh(s))) == 4


# --- Productlane ------------------------------------------------------------------------------

PRODUCTLANE = {"apiKey": "pl-secret-key", "email": "me@team.example"}
THREADS = "productlane.com/api/v2/threads"


def test_productlane_insight(data):
    site = Site({f"POST {THREADS}": lambda *_: (201, {"id": "th_1"}), f"PATCH {THREADS}/th_1": {"id": "th_1"}})
    with start("productlane", data, site, secrets=["pl-secret-key"]) as p:
        s, _ = p.open("index", preferences=PRODUCTLANE)
        assert choices(p, s, "painLevel") == ["UNKNOWN", "LOW", "MEDIUM", "HIGH"] and choices(p, s, "state") == ["NEW", "PROCESSED", "COMPLETED"]
        submit(p, s, "Submit Insight", error="Write the feedback first")
        submit(p, s, "Submit Insight", error="not an e-mail", text="a", email="nobody")
        assert wrong(p, s) == {"email": "This is not an e-mail address"} and not site.calls
        reply = submit(p, s, "Submit Insight", text="Нужен <экспорт> 🙂\nв CSV", email="me@team.example", painLevel="HIGH")
        key, query, body, headers = site.calls[0]
        assert headers["authorization"] == "Bearer pl-secret-key" and not query
        assert body == {"text": "<p>Нужен &lt;экспорт&gt; 🙂<br>в CSV</p>", "pain_level": "HIGH", "status": "open", "notify": {"email": False}, "contact_email": "me@team.example"}, body
        assert said(reply).startswith("Insight Submitted") and copied(p) == "https://productlane.com/feedback/th_1"
        # The form is gone, so the same words cannot be sent again by mistake.
        assert not fields(p, s) and "clipboard" in page(reply)
        do(p, s, "Open Insight")
        assert opened(p) == "https://productlane.com/feedback/th_1"
        do(p, s, "Submit Another Insight")
        assert fields(p, s)["text"]["props"]["defaultValue"] == ""
        submit(p, s, "Submit Insight", text="b", email="", state="COMPLETED")
        assert [call[0].split()[0] for call in site.calls] == ["POST", "POST", "PATCH"] and site.calls[1][2]["status"] == "done" and "contact_email" not in site.calls[1][2]
        assert site.calls[2][2] == {"status": "done", "closed_loop": True}
        # When only the last step fails, the insight is there all the same.
        site.table.pop(f"PATCH {THREADS}/th_1")
        do(p, s, "Submit Another Insight")
        reply = submit(p, s, "Submit Insight", text="c", state="COMPLETED")
        assert "marked as processed" in page(reply)
        site.table[f"POST {THREADS}"] = {"id": "../../x"}
        do(p, s, "Submit Another Insight")
        reply = submit(p, s, "Submit Insight", text=LONG, state="PROCESSED")
        assert "did not say where" in page(reply) and "Open Insight" not in offers(p, s)


def test_productlane_trouble(data):
    site = Site({f"POST {THREADS}": {"id": "th_2"}})
    with start("productlane", data, site, secrets=["pl-secret-key"]) as p:
        s, view = p.open("index")
        assert "API Key Missing" in page(view) and "Open Settings" in offers(p, s)
        s, _ = p.open("index", preferences=PRODUCTLANE)
        for down, message in [
            ((401, {"error": {"message": "Bad key pl-secret-key"}}), "Not Signed In: Productlane says: Bad key •••"), ((403, {"error": {"code": "scope_required", "message": "x"}}), "The Key May Not Write"),
            ((410, {"error": {"code": "api_v1_removed"}}), "Old API Key"), ((422, {"error": {"message": "Invalid", "details": [{"message": "text too long"}]}}), "text too long"),
            ((500, "<html>"), "Service Trouble"), ((429, ""), "Too Many Requests"), ((200, "<html>"), "Unreadable Answer"),
        ]:
            site.down, before = down, len(site.calls)
            submit(p, s, "Submit Insight", error=message, text="Важно 🙂")
            assert len(site.calls) == before + 1, "A change is sent once"
        assert fields(p, s)["text"]["props"]["defaultValue"] == "Важно 🙂" and not called(p, "host.clipboard.write")
        site.down = None
        assert said(submit(p, s, "Submit Insight")).startswith("Insight Submitted")


# --- Ideate -----------------------------------------------------------------------------------

APPS = [{"path": "/srv/apps/Zed.app", "name": "Zed"}, {"path": "/srv/apps/Code.app", "name": "Код 🙂"}, {"path": "shell:x", "name": "Aaa"}, {"path": "", "name": "?"}]


def test_ideate_presets_and_projects(data):
    base = data.resolve() / "Проекты 🚀"
    with start("ideate", data, effects={"host.apps.list": APPS}) as p:
        c, view = p.open("create-project")
        assert "No Presets Yet" in page(view)
        s, _ = p.open("add-init-preset")
        assert choices(p, s, "ideApp") == ["/srv/apps/Zed.app", "/srv/apps/Code.app", "shell:x"], "Apps that take a folder come first"
        submit(p, s, "Save", error="Preset name is required")
        assert set(wrong(p, s)) == {"name", "path"}
        submit(p, s, "Save", name="Сайт", path=[str(base)], ideApp="/srv/apps/Code.app", command="echo made> made.txt")
        assert not fields(p, s), "The form is gone, so nothing is saved twice"
        do(p, s, "Add Another Preset")
        submit(p, s, "Save", error="already exists", name="Сайт", path=[str(base)])
        submit(p, s, "Save", name="Без команды", path=[str(base)])
        do(p, c, "Refresh")
        assert choices(p, c, "preset") == ["Сайт", "Без команды"]
        details = [node["props"]["text"] for node in nodes(p.shows[c]["root"]) if node["type"] == "Form.Description"][0]
        assert "echo made" in details and "Код 🙂" in details
        assert "No command" in json.dumps(change(p, c, "preset", "Без команды"), ensure_ascii=False)
        submit(p, c, "Create Project", error="Project name is required", preset="Сайт")
        submit(p, c, "Create Project", error="cannot be part of a folder", preset="Сайт", projectName="../вне")
        assert not (base.parent / "вне").exists()
        reply = submit(p, c, "Create Project", preset="Сайт", projectName="Мой блог/v1")
        folder = base / "Мой блог" / "v1"
        assert (folder / "made.txt").read_text().strip() == "made" and said(reply).startswith("Project Created")
        assert called(p, "host.shell.openWithApp") == [{"path": str(folder), "appPath": "/srv/apps/Code.app"}]
        do(p, c, "Create Another Project")
        assert fields(p, c)["projectName"]["props"]["defaultValue"] == ""
        submit(p, c, "Create Project", preset="Без команды", projectName="x")
        assert list((base / "x").iterdir()) == []


def test_ideate_manage_presets(data):
    base = data.resolve() / "base"
    with start("ideate", data, effects={"host.apps.list": lambda _: list(p.apps)}) as p:
        p.apps = APPS
        s, view = p.open("manage-presets")
        assert empty(view)[0] == "No Presets Yet"
        do(p, s, "Add Preset")
        view = submit(p, s, "Save", name="Один", path=[str(base)], command="exit 3")
        assert titles(view) == ["Один"] and item(view, "Один")["subtitle"] == "exit 3", "Back in the list"
        do(p, s, "Edit Preset", "Один")
        submit(p, s, "Save", error="Preset name is required", name=" ")
        view = submit(p, s, "Save", name="Два 🙂")
        assert titles(view) == ["Два 🙂"]
        assert empty(p.search(s, "нет такого"))[0] == "No Results"
        p.search(s, "")
        # A command that fails leaves the folder and says so; the input stays.
        c, _ = p.open("create-project")
        submit(p, c, "Create Project", error="The Folder Exists, but Is Not Ready", projectName="p")
        assert (base / "p").is_dir() and not called(p, "host.shell.openWithApp") and fields(p, c)["projectName"]["props"]["defaultValue"] == "p"
        p.apps = APPS[:1]
        do(p, s, "Edit Preset", "Два 🙂")
        submit(p, s, "Save", command="")
        p.apps = APPS[2:]
        submit(p, c, "Create Project", error="Zed is not installed", projectName="q")
        assert not (base / "q").exists(), "Nothing is left half done"
        p.apps, p.effects["host.shell.openWithApp"] = APPS, RuntimeError("busy")
        submit(p, c, "Create Project", error="Did Not Open", projectName="q")
        p.say["response"] = 0
        do(p, s, "Delete Preset", "Два 🙂")
        assert len(asked(p)) == 1 and titles(do(p, s, "Edit Preset", "Два 🙂")) == []
        back(p, s)
        p.say["response"] = 1
        assert empty(do(p, s, "Delete Preset", "Два 🙂"))[0] == "No Presets Yet" and (base / "p").is_dir()


# --- WebBites ---------------------------------------------------------------------------------

WEBBITES = {"email": "me@team.example", "password": "wb-password"}


class WebBites(Site):
    def __init__(self, count=0):
        base = "POST api.webbites.io/v1/"
        super().__init__({base + "auth/login": self.login, base + "search": self.search, base + "content/startSaveProcess": self.save, base + "auth/logout": lambda *_: {"success": True}})
        self.valid, self.logins, self.saved, self.asked = None, 0, [], []
        self.hits = [
            {"objectId": "a1", "type": "website", "url": "https://site.example/a", "siteTitle": "Статья 🙂", "siteScreenshot": {"url": "https://img.example/a.png"}, "siteLogo": "https://img.example/l.png", "createdAt": "2026-01-02T12:00:00Z"},
            {"objectId": "n1", "type": "textNote", "textNote": "<p>Купить&nbsp;хлеб</p>", "createdAt": {"iso": "2026-01-03T12:00:00Z"}},
            *({"objectId": f"x{n}", "type": "movie", "url": f"https://m.example/{n}", "siteTitle": f"Фильм {n}"} for n in range(count))]

    def login(self, query, body, headers):
        if body != {"username": "me@team.example", "password": "wb-password"}:
            return 401, {"message": "Wrong password wb-other"}
        self.logins += 1
        self.valid = f"wb-session-{self.logins}"
        return {"success": True, "sessionToken": self.valid, "user": {"id": "u1"}}

    def allowed(self, headers):
        return self.valid and headers.get("authorization") == f"Bearer {self.valid}"

    def search(self, query, body, headers):
        if not self.allowed(headers):
            return 401, {"message": "Unauthorized"}
        self.asked.append(body)
        found = [hit for hit in self.hits if body["query"].lower() in json.dumps(hit, ensure_ascii=False).lower()]
        return {"search": {"hits": found[body["page"] * 40:][:40]}}

    def save(self, query, body, headers):
        if not self.allowed(headers):
            return 401, {"message": "Unauthorized"}
        self.saved.append(body)
        return {"success": True}


def test_webbites_browse(data):
    site, secrets = WebBites(43), ["wb-password", "wb-session"]
    with start("webbites", data, site, secrets=secrets) as p:
        s, view = p.open("webbites", preferences=WEBBITES)
        shown = titles(view, "Grid.Item")
        assert len(shown) == 40 and shown[:3] == ["Статья 🙂", "📝 Купить хлеб", "🎬 Фильм 0"] and view["root"]["props"]["columns"] == 3
        assert cell(view, "Статья 🙂")["content"] == "https://img.example/a.png" and cell(view, "📝 Купить хлеб")["content"].startswith("https://webbites.io/gradients/gradient")
        assert site.asked[0] == {"query": "", "acl": "u1", "orderBy": "newFirst", "page": 0, "hitsPerPage": 40, "filters": None}
        view = more(p, s)
        assert len(titles(view, "Grid.Item")) == 45 and view["root"]["props"]["pagination"] == {"hasMore": False}
        do(p, s, "Open in Browser", "Статья 🙂")
        assert opened(p) == "https://site.example/a"
        do(p, s, "Open in Browser", "📝 Купить хлеб")
        assert opened(p) == "https://www.webbites.io/app?bookmarkId=n1"
        do(p, s, "Copy URL", "Статья 🙂")
        assert copied(p) == "https://site.example/a"
        assert choose(p, s, "8")["root"]["props"]["columns"] == 8
        view = choose(p, s, "list")
        assert side(view, "Статья 🙂")[1] == "🔗" and side(view, "Купить хлеб")[0].endswith("2026") and item(view, "Статья 🙂")["icon"] == "https://img.example/l.png"
        view = p.search(s, "хлеб")
        assert titles(view) == ["Купить хлеб"] and site.asked[-1]["query"] == "хлеб"
        assert empty(p.search(s, "new.example/страница"))[0] == "No Results"
        reply = do(p, s, "Save “new.example/страница” to WebBites")
        assert said(reply) == "Saved to WebBites: https://new.example/страница"
        assert (site.saved[0]["url"], site.saved[0]["title"]) == ("https://new.example/страница",) * 2 and len(site.saved) == 1
        p.search(s, "просто слова")
        do(p, s, "Save “просто слова” to WebBites", error="Only web addresses")
        assert site.logins == 1
    with start("webbites", data, site, secrets=secrets) as p:
        # The session and the kind of view are remembered.
        s, view = p.open("webbites", preferences=WEBBITES)
        assert view["root"]["type"] == "List" and site.logins == 1
        # A session that ran out is renewed once and without a question.
        site.valid = "other"
        assert titles(do(p, s, "Refresh"))[0] == "Статья 🙂" and site.logins == 2
        reply = do(p, s, "Sign Out")
        assert empty(reply)[0] == "Signed Out" and len(site.sent("POST api.webbites.io/v1/auth/logout")) == 1
        assert titles(do(p, s, "Refresh"))[0] == "Статья 🙂" and site.logins == 3


def test_webbites_trouble(data):
    site = WebBites()
    with start("webbites", data, site, secrets=["wb-password", "wb-session", "wb-other"]) as p:
        s, view = p.open("webbites")
        assert empty(view)[0] == "Not Signed In" and "Open Settings" in offers(p, s) and not site.calls
        s, view = p.open("webbites", preferences={**WEBBITES, "password": "wb-other"})
        assert empty(view) == ("Sign-In Failed", "WebBites says: Wrong password •••") and "Open Settings" in offers(p, s) and len(site.calls) == 1
        for down, title in [((500, ""), "Sign-In Failed"), ((200, "<html>"), "Sign-In Failed"), ((200, '{"success": false}'), "Sign-In Failed")]:
            site.down = down
            s, view = p.open("webbites", preferences=WEBBITES)
            assert empty(view)[0] == title and view["root"]["props"]["searchBarAccessory"], down
        site.down = None
        assert len(titles(do(p, s, "Refresh"), "Grid.Item")) == 2
        for down, title in [((503, ""), "Service Trouble"), ((200, '{"search": []}'), "Unreadable Answer")]:
            site.down = down
            assert empty(do(p, s, "Refresh"))[0] == title
        site.down, site.hits = None, []
        assert empty(do(p, s, "Refresh"))[0] == "No Bookmarks Yet"
        site.hits = [{"objectId": 5, "type": 7, "url": "javascript:alert(1)", "siteTitle": LONG, "siteScreenshot": "x"}, None, "junk"]
        assert len(titles(do(p, s, "Refresh"), "Grid.Item")) == 1


def test_webbites_save_command(data):
    site = WebBites()
    with start("webbites", data, site, secrets=["wb-password", "wb-session"]) as p:
        def save(text, **more):
            return p.open("save-to-webbites", preferences=WEBBITES, arguments={"content": text}, **more)[1]
        assert save("site.example/a?b=1")["message"] == "Bookmark saved to WebBites"
        assert save("https://site.example")["message"] == "Bookmark saved to WebBites"
        note = "Заметка 🙂 " * 10
        assert save(note)["message"] == "Note saved to WebBites"
        assert [body.get("url") for body in site.saved] == ["https://site.example/a?b=1", "https://site.example", None]
        assert site.saved[2]["textNote"] == note.strip() and site.saved[2]["title"] == note[:50] + "..." and len({body["customId"] for body in site.saved}) >= 1
        save(" ", error="Type an address")
        site.table["POST api.webbites.io/v1/content/startSaveProcess"] = {"success": False, "message": "Limit reached"}
        save("x.example", error="Limit reached")
        site.table["POST api.webbites.io/v1/content/startSaveProcess"] = (502, "")
        before = len(site.calls)
        save("x.example", error="has problems")
        assert len(site.calls) == before + 1, "A change is sent once"


# --- Dokploy ----------------------------------------------------------------------------------

KEY = "dokploy-secret-key"
DAY = "2026-02-03T12:00:00.000Z"


class Server:
    """One Dokploy. `table` holds the answers by route: data, a (status, data), or a function of what
    was sent. `calls` lists the routes with what was sent."""

    def __init__(self, key=KEY, **table):
        self.key, self.down, self.calls = key, None, []
        self.tags = {"p1": ["t1"]}
        self.names = {"t1": "prod", "t2": "дом"}
        main = {
            "environmentId": "e1", "name": "main", "isDefault": True, "createdAt": DAY,
            "applications": [{"applicationId": "app1", "name": "Сайт 🚀", "appName": "site-abc", "applicationStatus": "done", "description": "Главный *сайт*", "createdAt": DAY}],
            "postgres": [{"postgresId": "pg1", "name": "База", "appName": "db-1", "applicationStatus": "running"}],
            "compose": [{"composeId": "st1", "name": "Стек", "appName": "stack-x", "composeStatus": "error"}],
        }
        self.projects = [
            {"projectId": "p1", "name": "Проект", "createdAt": DAY, "environments": [main, {"environmentId": "e2", "name": "staging", "redis": [{"redisId": "r1", "name": "Кэш", "appName": "cache"}]}]},
            {"projectId": "p2", "name": "Пустой", "createdAt": DAY, "environments": [{"environmentId": "e3", "name": "main"}]},
        ]
        self.table = {
            "user.all": [{"id": "m1", "role": "owner", "createdAt": DAY, "user": {"name": "Аня", "email": "a@team.example", "twoFactorEnabled": True}}, {"id": "m2", "role": "member", "user": {"email": "b@team.example"}}],
            "project.all": lambda _: [self.project(one) for one in self.projects],
            "project.one": lambda sent: next(self.project(one) for one in self.projects if one["projectId"] == sent["projectId"]),
            "tag.all": lambda _: [{"tagId": tag, "name": name, "color": "#3b82f6"} for tag, name in self.names.items()],
            "server.all": [{"serverId": "srv1", "name": "Второй"}],
            **table,
        }

    def project(self, one):
        return {**one, "projectTags": [{"tag": {"tagId": tag, "name": self.names[tag], "color": "#3b82f6"}} for tag in self.tags.get(one["projectId"], [])]}

    def sent(self, route):
        return [sent for name, sent in self.calls if name == route]

    def answer(self, route, sent):
        self.calls.append((route, sent))
        if self.down:
            return self.down
        answer = self.table.get(route)
        if callable(answer):
            answer = answer(sent)
        if route not in self.table:
            return 404, {"message": f"No route {route}"}
        return answer if isinstance(answer, tuple) else (200, answer)


class Dokploy:
    """The servers by host, and the public list of templates."""

    def __init__(self, first=None, **hosts):
        self.hosts = {"192.168.0.2": first or Server(), **hosts}
        self.templates = {}

    def __call__(self, method, host, path, query, headers, body):
        headers = {name.lower(): value for name, value in headers.items()}
        query, body = dict(parse_qsl(query, keep_blank_values=True)), json.loads(body) if body else None
        if host == "templates.dokploy.com":
            assert "x-api-key" not in headers, "The key was sent to another host"
            return self.templates.get(path, (404, ""))
        server = self.hosts[host]
        assert path.startswith("/api/"), path
        route = path.removeprefix("/api/")
        if headers.get("x-api-key") != server.key:
            return 401, {"message": f"Unauthorized {headers.get('x-api-key')}"}
        if route.startswith("trpc/"):
            sent = json.loads(query["input"])["json"] if method == "GET" else body["json"]
            status, answer = server.answer(route.removeprefix("trpc/"), sent)
            answer = {"result": {"data": {"json": answer}}} if status == 200 else {"error": {"json": answer}}
        else:
            status, answer = server.answer(route, query if method == "GET" else body)
        return status, answer if isinstance(answer, bytes) else json.dumps(answer).encode()


@contextmanager
def dokploy(data, server=None, secrets=(KEY,), site=None, **more):
    """Dokploy with one instance that was added by the form."""
    site = site or Dokploy(server)
    with start("dokploy", data, site, secrets=secrets, **more) as p:
        s, _ = p.open("instances")
        add_instance(p, s)
        yield p, s


def add_instance(p, s, name="Дом", url="http://192.168.0.2:3000/", key=KEY):
    do(p, s, "Add Instance")
    return submit(p, s, "Verify & Add", name=name, url=url, key=key)


def services(p, s):
    """Goes from the instances to the services of the first environment."""
    do(p, s, "Projects", "Дом")
    do(p, s, "Environments", "Проект")
    return do(p, s, "Services", "main")


def test_dokploy_instances(data):
    one, two = Server(), Server("other-secret")
    site = Dokploy(one, **{"dok.example": two})
    with start("dokploy", data, site, secrets=[KEY, "other-secret", "wrong-secret"]) as p:
        s, view = p.open("instances")
        assert empty(view)[0] == "No Instances Yet"
        do(p, s, "Add Instance")
        submit(p, s, "Verify & Add", error="Enter a name", url="http://u:p@192.168.0.2")
        assert set(wrong(p, s)) == {"name", "url"} and not one.calls
        submit(p, s, "Verify & Add", error="Enter the API key", name="Дом", url="http://192.168.0.2:3000")
        submit(p, s, "Verify & Add", error="Could Not Add: Dokploy did not accept this API key", name="Дом", url="http://192.168.0.2:3000", key="wrong-secret")
        assert fields(p, s)["name"]["props"]["defaultValue"] == "Дом" and fields(p, s)["key"]["props"]["defaultValue"] == ""
        one.down = (200, {"hello": 1})
        submit(p, s, "Verify & Add", error="not like Dokploy", key=KEY)
        one.down = None
        view = submit(p, s, "Verify & Add", key=KEY)
        assert said(view) == "Added: Дом" and item(view, "Дом")["subtitle"] == "http://192.168.0.2:3000"
        do(p, s, "Add Instance")
        submit(p, s, "Verify & Add", error="already uses this API key", name="x", url="https://dok.example", key=KEY)
        submit(p, s, "Verify & Add", name="Второй", key="other-secret")
        # The saved key stays with its server.
        do(p, s, "Edit Instance", "Дом")
        submit(p, s, "Save Instance", error="Enter the API key again", url="https://dok.example")
        view = submit(p, s, "Save Instance", name="Дом 2", url="http://192.168.0.2:3000/")
        assert titles(view) == ["Дом 2", "Второй"]
        do(p, s, "Projects", "Второй")
        view = back(p, s)
        assert side(view, "Второй") == ["Active"] and side(view, "Дом 2") == []
    with start("dokploy", data, site, secrets=[KEY, "other-secret"]) as p:
        s, view = p.open("instances")
        assert titles(view) == ["Дом 2", "Второй"]
        p.say["response"] = 0
        assert do(p, s, "Delete Instance", "Второй")["mode"] == "unchanged"
        p.say["response"] = 1
        view = do(p, s, "Delete Instance", "Второй")
        assert titles(view) == ["Дом 2"] and side(view, "Дом 2") == ["Active"] and len(asked(p)) == 2


def test_dokploy_projects(data):
    server = Server(**{"tag.assignToProject": lambda sent: server.tags.setdefault(sent["projectId"], []).append(sent["tagId"]) or True})
    server.table |= {"project.create": {"projectId": "p3"}, "environment.create": {}, "project.remove": True, "tag.create": {"tagId": "t3"}, "tag.removeFromProject": lambda sent: server.tags[sent["projectId"]].remove(sent["tagId"]) or True}
    with dokploy(data, server) as (p, s):
        view = do(p, s, "Projects", "Дом")
        assert titles(view) == ["Проект", "Пустой"] and item(view, "Проект")["subtitle"] == "2 environments" and side(view, "Проект")[0] == "prod"
        do(p, s, "Open in Dokploy", "Проект")
        assert opened(p) == "http://192.168.0.2:3000/dashboard/project/p1/environment/e1"
        do(p, s, "Filter by Tag", "Проект")
        view = do(p, s, "Show Projects", "prod")
        assert titles(view) == ["Проект"] and said(view) == "Projects Filtered: prod"
        do(p, s, "Filter by Tag", "Проект")
        assert len(titles(do(p, s, "Show All Projects", "Show All Projects"))) == 2
        do(p, s, "Edit Tags", "Пустой")
        view = do(p, s, "Add Tag", "дом")
        assert said(view) == "Tag Added: дом" and side(view, "дом") == ["On this project"] and server.sent("tag.assignToProject") == [{"projectId": "p2", "tagId": "t2"}]
        do(p, s, "Create Tag", "дом")
        submit(p, s, "Create Tag", error="at least 2", name="x")
        server.table["tag.assignToProject"] = (409, {"message": "exists"})
        view = submit(p, s, "Create Tag", name="новый")
        assert said(view) == "Tag Created and Added: новый" and server.sent("tag.create") == [{"name": "новый", "color": "#3b82f6"}]
        assert side(do(p, s, "Remove Tag", "дом"), "дом") == []
        back(p, s)
        do(p, s, "Create Project", "Проект")
        submit(p, s, "Create", error="Enter a name")
        submit(p, s, "Create", name="Новый 🙂", description="а")
        assert server.sent("project.create") == [{"name": "Новый 🙂", "description": "а"}]
        do(p, s, "Delete Project", "Проект", error="still has services")
        p.say["response"] = 0
        do(p, s, "Delete Project", "Пустой")
        assert not server.sent("project.remove")
        p.say["response"] = 1
        do(p, s, "Delete Project", "Пустой")
        assert server.sent("project.remove") == [{"projectId": "p2"}] and len(asked(p)) == 2
        view = do(p, s, "Environments", "Проект")
        assert titles(view) == ["main", "staging"] and item(view, "main")["subtitle"] == "3 services"
        do(p, s, "Create Environment", "main")
        submit(p, s, "Create", name="qa")
        assert server.sent("environment.create") == [{"name": "qa", "description": "", "projectId": "p1"}]
        do(p, s, "Delete Environment", "staging", error="still has services")
        # A failure is readable and Refresh recovers from it.
        for down, title in [((500, {}), "Service Trouble"), ((429, {}), "Too Many Requests"), ((200, b"<html>"), "Unreadable Answer")]:
            server.down = down
            assert empty(do(p, s, "Refresh"))[0] == title
        server.down = None
        assert titles(do(p, s, "Refresh")) == ["main", "staging"]
        assert empty(p.search(s, "нет"))[0] == "No Results"


def test_dokploy_services(data):
    done = ["application.deploy", "application.redeploy", "application.reload", "application.stop", "compose.start", "postgres.rebuild", "application.delete", "postgres.remove"]
    server = Server(**dict.fromkeys(done, True))
    server.table |= {
        "domain.byApplicationId": [{"domainId": "d1", "host": "site.example", "https": True, "path": "/"}],
        "domain.byComposeId": [{"domainId": "d2", "host": "a.example", "path": "/x", "serviceName": "web"}, {"domainId": "d3", "host": "b.example", "https": True}, {"domainId": "d4", "host": "off.example", "enabled": False}],
    }
    with dokploy(data, server) as (p, s):
        view = services(p, s)
        assert titles(view) == ["Сайт 🚀", "База", "Стек"] and side(view, "Стек") == ["error"]
        about = row_facts(view, "Сайт 🚀")
        assert (about["Application Name"], about["Type"]) == ("site-abc", "application")
        assert "Redeploy" not in offers(p, s, "База") and "Reload" not in offers(p, s, "Стек") and "View Domains" not in offers(p, s, "База")
        p.say["response"] = 0
        for title in ("Deploy", "Redeploy", "Reload", "Stop"):
            assert do(p, s, title, "Сайт 🚀")["mode"] == "unchanged"
        do(p, s, "Rebuild", "База")
        do(p, s, "Delete Service", "База")
        assert len(asked(p)) == 6 and "Everything stored in it is deleted" in asked(p)[4]["message"] and not any(server.sent(route) for route in done)
        p.say["response"] = 1
        assert said(do(p, s, "Deploy", "Сайт 🚀")) == "Deployed: Сайт 🚀"
        do(p, s, "Reload", "Сайт 🚀")
        do(p, s, "Rebuild", "База")
        questions = len(asked(p))
        do(p, s, "Start", "Стек")
        assert len(asked(p)) == questions, "Starting needs no question"
        do(p, s, "Delete Service", "База")
        assert {route: server.sent(route) for route in done if server.sent(route)} == {
            "application.deploy": [{"applicationId": "app1"}], "application.reload": [{"applicationId": "app1", "appName": "site-abc"}], "compose.start": [{"composeId": "st1"}],
            "postgres.rebuild": [{"postgresId": "pg1"}], "postgres.remove": [{"postgresId": "pg1"}]}
        server.table["application.stop"] = (500, {"message": f"Docker said no to {KEY}"})
        do(p, s, "Stop", "Сайт 🚀", error="Could Not Stop: Dokploy says: Docker said no to •••")
        assert len(server.sent("application.stop")) == 1, "A change is sent once"
        do(p, s, "Open in Dokploy", "Сайт 🚀")
        assert opened(p) == "http://192.168.0.2:3000/dashboard/project/p1/environment/e1/services/application/app1"
        do(p, s, "Open Website", "Сайт 🚀")
        assert opened(p) == "https://site.example/"
        view = do(p, s, "Open Website", "Стек")
        assert titles(view) == ["http://a.example/x", "https://b.example"]
        do(p, s, "Open in Browser", "http://a.example/x")
        assert opened(p) == "http://a.example/x"
        back(p, s)
        server.table["domain.byApplicationId"] = []
        do(p, s, "Open Website", "Сайт 🚀", error="Has No Domain")


def test_dokploy_logs_and_deployments(data):
    rows = [
        {"deploymentId": "old", "title": "Первый", "status": "done", "createdAt": "2026-01-01T00:00:00Z", "rollbackId": "rb1"},
        {"deploymentId": "new", "title": "Второй", "status": "running", "createdAt": DAY, "pid": "77", "description": "ветка main"},
        {"deploymentId": "bare", "title": "Третий", "status": "running", "createdAt": "2026-01-02T00:00:00Z"},
    ]
    done = ["rollback.rollback", "deployment.killProcess", "deployment.removeDeployment", "application.killBuild", "application.cleanQueues"]
    server = Server(**dict.fromkeys(done, True))
    server.table |= {
        "application.readLogs": "\x1b[32mготово\x1b[0m\nстрока ``` два", "compose.readLogs": "", "deployment.readLogs": "сборка", "deployment.all": rows,
        "deployment.queueList": [{"state": "waiting", "data": {"applicationId": "app1"}}, {"state": "waiting", "data": {"applicationId": "zz"}}],
        "compose.one": {"appName": "stack-x"}, "compose.loadServices": ["web", {"name": "db"}],
        "docker.getContainers": [{"containerId": "c1", "name": "stack-x-web-1", "state": "running", "status": "Up"}, {"containerId": "c9", "name": "stack-x-other-web-1", "state": "running"}],
    }
    with dokploy(data, server) as (p, s):
        services(p, s)
        view = do(p, s, "View Logs", "Сайт 🚀")
        assert "готово\nстрока" in page(view) and page(view).startswith("````") and server.sent("application.readLogs") == [{"applicationId": "app1", "tail": 200, "since": "all"}]
        assert p.refresh(s)["mode"] == "unchanged"
        do(p, s, "Start Following")
        server.table["application.readLogs"] = "ещё"
        assert "ещё" in page(p.refresh(s))
        server.down = (500, {})
        assert p.refresh(s)["mode"] == "unchanged", "One missed update does not take the log away"
        server.down = None
        do(p, s, "Stop Following")
        do(p, s, "Copy Logs")
        assert copied(p) == "ещё"
        back(p, s)
        view = do(p, s, "View Logs", "Стек")
        assert titles(view) == ["stack-x-web-1"], "Only the containers of this stack"
        view = do(p, s, "View Logs", "stack-x-web-1")
        assert page(view) == "No logs yet." and server.sent("compose.readLogs")[0]["containerId"] == "c1"
        do(p, s, "Change Container")
        back(p, s)

        view = do(p, s, "View Deployments", "Сайт 🚀")
        assert titles(view) == ["Второй", "Третий", "Первый", "Stop Running Builds", "Cancel Queued Deployments"] and item(view, "Cancel Queued Deployments")["subtitle"] == "1 waiting to start"
        assert "Roll Back" in offers(p, s, "Первый") and "Roll Back" not in offers(p, s, "Второй")
        assert "Cancel Deployment" in offers(p, s, "Второй") and "Cancel Deployment" not in offers(p, s, "Третий")
        assert "сборка" in page(do(p, s, "View Build Logs", "Второй")) and server.sent("deployment.readLogs")[0]["deploymentId"] == "new"
        back(p, s)
        steps = [("Roll Back", "Первый"), ("Cancel Deployment", "Второй"), ("Delete Record", "Первый"), ("Stop Running Builds", "Stop Running Builds"), ("Cancel Queued Deployments", "Cancel Queued Deployments")]
        p.say["response"] = 0
        for title, row in steps:
            do(p, s, title, row)
        assert len(asked(p)) == 5 and not any(server.sent(route) for route in done)
        p.say["response"] = 1
        for title, row in steps:
            do(p, s, title, row)
        assert [server.sent(route) for route in done] == [[{"rollbackId": "rb1"}], [{"deploymentId": "new"}], [{"deploymentId": "old"}], [{"applicationId": "app1"}], [{"applicationId": "app1"}]]
        # An older Dokploy shows no queue; that must not hide the history.
        del server.table["deployment.queueList"]
        assert item(do(p, s, "Refresh"), "Cancel Queued Deployments")["subtitle"] == "The queue could not be checked"


def test_dokploy_environment_and_databases(data):
    app = {"env": "SECRET_A=env-secret-1\n# заметка", "buildType": "dockerfile", "buildArgs": "NODE=20", "buildSecrets": None, "createEnvFile": False}
    database = {"appName": "db-1", "databaseUser": "u", "databasePassword": "p@ss", "databaseName": "main", "externalPort": None}
    server = Server(**{"application.one": app, "application.saveEnvironment": True, "postgres.one": database, "settings.getIp": "203.0.113.7"})
    with dokploy(data, server) as (p, s):
        services(p, s)
        view = do(p, s, "View Environment", "Сайт 🚀")
        assert "env-secret-1" not in json.dumps(view) and "SECRET_A=••••" in page(view) and "# заметка" in page(view) and "Build Arguments (1)" in page(view)
        assert "env-secret-1" in page(do(p, s, "Reveal Values"))
        assert "env-secret-1" not in page(do(p, s, "Hide Values"))
        do(p, s, "Copy Environment File")
        assert copied(p) == app["env"]
        do(p, s, "Edit Variables")
        server.table["application.saveEnvironment"] = (400, {"message": "Invalid", "issues": [{"path": ["env"], "message": "bad"}]})
        submit(p, s, "Save", error="Invalid - env: bad", env="A=1")
        assert fields(p, s)["env"]["props"]["defaultValue"] == "A=1"
        server.table["application.saveEnvironment"] = True
        view = submit(p, s, "Save")
        # Dokploy tells "never set" from "empty", so what was not edited goes back as it came.
        assert server.sent("application.saveEnvironment")[-1] == {"applicationId": "app1", "env": "A=1", "buildArgs": "NODE=20", "buildSecrets": None, "createEnvFile": False}
        assert said(view).startswith("Environment Saved")
        back(p, s)
        do(p, s, "Copy Internal Connection String", "База")
        assert copied(p) == "postgresql://u:p%40ss@db-1:5432/main"
        do(p, s, "Copy External Connection String", "База", error="Not Published")
        database["externalPort"] = 6000
        do(p, s, "Copy External Connection String", "База")
        assert copied(p) == "postgresql://u:p%40ss@203.0.113.7:6000/main"
        do(p, s, "Copy Password", "База")
        assert copied(p) == "p@ss" and "p@ss" not in json.dumps(p.replies)


def test_dokploy_domains(data):
    domain = {"domainId": "d1", "host": "site.example", "https": True, "path": "/", "port": 3000, "enabled": True}
    server = Server(**{
        "domain.byApplicationId": lambda _: [domain], "application.one": {"serverId": "srv1", "appName": "site-abc"}, "domain.create": {}, "domain.delete": True, "domain.one": lambda _: domain,
        "domain.toggleEnable": lambda _: domain.update(enabled=not domain["enabled"]) or {"enabled": domain["enabled"]},
        "domain.canGenerateTraefikMeDomains": True, "domain.generateDomain": "auto.example", "domain.validateDomain": {"isValid": False},
        "domain.byComposeId": [], "compose.one": {}, "compose.loadServices": ["web", "db"],
    })
    with dokploy(data, server) as (p, s):
        services(p, s)
        view = do(p, s, "View Domains", "Сайт 🚀")
        assert side(view, "site.example") == ["3000", "HTTPS"]
        do(p, s, "Copy URL", "site.example")
        assert copied(p) == "https://site.example"
        do(p, s, "Add Domain", "site.example")
        submit(p, s, "Add Domain", error="Enter a host", port="99999", certificateType="custom")
        assert set(wrong(p, s)) == {"host", "port", "customCertResolver"}
        submit(p, s, "Generate Domain", port="80", certificateType="letsencrypt")
        assert fields(p, s)["host"]["props"]["value"] == "auto.example" and server.sent("domain.generateDomain") == [{"appName": "site-abc", "serverId": "srv1"}]
        submit(p, s, "Check DNS", error="DNS Does Not Point Here Yet")
        server.table["domain.validateDomain"] = True
        assert said(submit(p, s, "Check DNS")).startswith("DNS Points to This Server")
        submit(p, s, "Add Domain", path="/api")
        assert server.sent("domain.create") == [{"host": "auto.example", "path": "/api", "https": True, "domainType": "application", "applicationId": "app1", "port": 80, "certificateType": "letsencrypt"}]
        view = do(p, s, "Disable Domain", "site.example")
        assert side(view, "site.example")[-1] == "Disabled" and len(asked(p)) == 1
        do(p, s, "Enable Domain", "site.example")
        assert domain["enabled"] and len(asked(p)) == 1 and len(server.sent("domain.toggleEnable")) == 2
        # Somebody else was faster: nothing is flipped back.
        domain["enabled"] = False
        assert said(do(p, s, "Disable Domain", "site.example")).startswith("Nothing to Change") and len(server.sent("domain.toggleEnable")) == 2
        do(p, s, "Delete Domain", "site.example")
        assert server.sent("domain.delete") == [{"domainId": "d1"}]
        back(p, s)
        view = do(p, s, "View Domains", "Стек")
        assert empty(view)[0] == "No Domains"
        do(p, s, "Add Domain")
        assert choices(p, s, "container") == ["web", "db"] and "Generate Domain" not in offers(p, s)
        submit(p, s, "Add Domain", host="s.example", container="db", https=False)
        assert server.sent("domain.create")[-1] == {"host": "s.example", "path": None, "https": False, "domainType": "compose", "composeId": "st1", "serviceName": "db"}


def test_dokploy_backups_and_schedules(data):
    backup = {"backupId": "b1", "schedule": "0 1 * * *", "enabled": True, "prefix": "ночь", "destinationId": "s1", "keepLatestCount": 3, "database": "main", "destination": {"name": "Ведро", "secretAccessKey": "s3-secret"}}
    schedule = {"scheduleId": "c1", "name": "Уборка", "cronExpression": "0 0 * * *", "command": "echo 1", "shellType": "sh", "enabled": False}
    server = Server(**{
        "postgres.one": {"backups": [backup]}, "destination.all": [{"destinationId": "s1", "name": "Ведро", "secretAccessKey": "s3-secret"}], "backup.create": {}, "backup.update": {}, "backup.remove": True, "backup.manualBackupPostgres": True,
        "schedule.list": [schedule], "schedule.create": {}, "schedule.update": {}, "schedule.delete": True, "schedule.runManually": {"status": "error"},
        "deployment.allByType": [{"deploymentId": "r1", "title": "Run 1", "status": "error", "createdAt": DAY}], "deployment.readLogs": "лог",
    })
    with dokploy(data, server, secrets=[KEY, "s3-secret"]) as (p, s):
        services(p, s)
        view = do(p, s, "View Backups", "База")
        assert side(view, "ночь") == ["Ведро"]
        assert said(do(p, s, "Run Backup Now", "ночь")) == "Backup Complete: ночь" and server.sent("backup.manualBackupPostgres") == [{"backupId": "b1"}]
        do(p, s, "Edit Backup", "ночь")
        submit(p, s, "Save", error="whole number", keepLatestCount="-1")
        submit(p, s, "Save", keepLatestCount="")
        assert server.sent("backup.update") == [{"schedule": "0 1 * * *", "enabled": True, "prefix": "ночь", "destinationId": "s1", "keepLatestCount": 0, "database": "main", "databaseType": "postgres", "postgresId": "pg1", "backupId": "b1"}]
        do(p, s, "Add Backup", "ночь")
        submit(p, s, "Add Backup", error="Enter a prefix")
        do(p, s, "Add Destination")
        assert "bucket" in fields(p, s)
        back(p, s)
        submit(p, s, "Add Backup", prefix="день", database="main")
        assert server.sent("backup.create")[0]["prefix"] == "день"
        do(p, s, "Delete Backup", "ночь")
        assert server.sent("backup.remove") == [{"backupId": "b1"}] and len(asked(p)) == 1
        back(p, s)
        view = do(p, s, "View Schedules", "Сайт 🚀")
        assert side(view, "Уборка") == ["Disabled"] and server.sent("schedule.list") == [{"id": "app1", "scheduleType": "application"}]
        do(p, s, "Run Now", "Уборка", error="Run Failed")
        view = do(p, s, "View Runs", "Уборка")
        assert titles(view) == ["Run 1"] and "лог" in page(do(p, s, "View Logs", "Run 1"))
        back(p, s)
        back(p, s)
        do(p, s, "Edit Schedule", "Уборка")
        submit(p, s, "Save", command="echo 2", enabled=True)
        assert server.sent("schedule.update") == [{"name": "Уборка", "description": None, "cronExpression": "0 0 * * *", "command": "echo 2", "shellType": "sh", "timezone": None, "enabled": True, "scheduleType": "application", "applicationId": "app1", "scheduleId": "c1"}]
        do(p, s, "Add Schedule", "Уборка")
        submit(p, s, "Add Schedule", error="Enter a name")
        submit(p, s, "Add Schedule", name="Новая", command="ls", timezone="Europe/Berlin")
        assert server.sent("schedule.create")[0]["timezone"] == "Europe/Berlin"
        do(p, s, "Delete Schedule", "Уборка")
        assert server.sent("schedule.delete") == [{"scheduleId": "c1"}] and len(asked(p)) == 2


def test_dokploy_create_services(data):
    server = Server(**{"application.create": {}, "mysql.create": {}, "redis.create": {}, "compose.deployTemplate": {}, "compose.previewTemplate": {"template": {"domains": [{"host": "x.example", "path": "/", "port": 80, "serviceName": "web"}], "envs": ["A=1"], "mounts": []}}})
    site = Dokploy(server)
    meta = [{"id": "n8n", "name": "n8n", "description": "Потоки", "version": "1.0", "logo": "n8n.svg", "tags": ["automation"], "links": {"github": "https://github.example/n8n"}}, {"id": "blog", "name": "Блог 🙂", "links": {}}, {"name": "broken"}]
    site.templates = {"/meta.json": (200, meta), "/blueprints/n8n/docker-compose.yml": (200, "services: {}"), "/blueprints/n8n/template.toml": (200, "[config]")}
    with dokploy(data, site=site, secrets=[KEY, "db-pass", "root-pass"]) as (p, s):
        services(p, s)
        do(p, s, "Create Application", "Сайт 🚀")
        assert choices(p, s, "serverId") == ["", "srv1"] and fields(p, s)["appName"]["props"]["defaultValue"] == "main-"
        submit(p, s, "Create", error="Enter a name")
        submit(p, s, "Create", name="API 🙂", appName="api", serverId="srv1")
        assert server.sent("application.create") == [{"name": "API 🙂", "appName": "api", "description": "", "projectId": "p1", "environmentId": "e1", "serverId": "srv1"}]
        do(p, s, "Create Database", "Сайт 🚀")
        assert "databaseRootPassword" not in fields(p, s)
        change(p, s, "dbType", "mysql")
        submit(p, s, "Create", error="Enter a name", databasePassword="db-pass")
        assert set(wrong(p, s)) == {"name", "databaseName", "databaseUser", "databaseRootPassword"} and fields(p, s)["databasePassword"]["props"]["defaultValue"] == ""
        server.table["mysql.create"] = (400, {"message": "The password db-pass is weak"})
        values = {"name": "БД", "appName": "bd", "databaseName": "main", "databaseUser": "u", "databasePassword": "db-pass", "databaseRootPassword": "root-pass"}
        submit(p, s, "Create", error="The password ••• is weak", **values)
        server.table["mysql.create"] = {}
        submit(p, s, "Create", **values)
        sent = server.sent("mysql.create")[-1]
        assert (sent["databaseName"], sent["databasePassword"], sent["databaseRootPassword"], sent["environmentId"]) == ("main", "db-pass", "root-pass", "e1")
        do(p, s, "Create Database", "Сайт 🚀")
        change(p, s, "dbType", "redis")
        assert "databaseUser" not in fields(p, s)
        back(p, s)

        view = do(p, s, "Create from Template", "Сайт 🚀")
        assert titles(view) == ["n8n", "Блог 🙂"] and item(view, "n8n")["icon"] == {"source": "https://templates.dokploy.com/blueprints/n8n/n8n.svg"}
        assert titles(do(p, s, "Add Bookmark", "Блог 🙂")) == ["Блог 🙂", "n8n"]
        view = do(p, s, "Preview", "n8n")
        assert "x.example (port 80)" in page(view) and "A=1" in page(view) and facts(view["root"])["Version"] == "1.0"
        assert json.loads(base64.b64decode(server.sent("compose.previewTemplate")[0]["base64"])) == {"compose": "services: {}", "config": "[config]"}
        back(p, s)
        do(p, s, "Preview", "Блог 🙂")
        assert "Could not load" in page(p.shows[s])
        back(p, s)
        servers, server.table["server.all"] = server.table["server.all"], (500, {})
        do(p, s, "Deploy", "n8n")
        assert "Deploy" not in offers(p, s)
        server.table["server.all"] = servers
        do(p, s, "Retry Loading Servers")
        view = submit(p, s, "Deploy")
        assert server.sent("compose.deployTemplate") == [{"environmentId": "e1", "id": "n8n"}] and said(view) == "Template Deployed: n8n" and "Сайт 🚀" in titles(view)


def test_dokploy_docker(data):
    containers = [{"containerId": "c1", "name": "stack-x-web-1", "image": "nginx", "state": "running", "status": "Up 2 hours"}, {"containerId": "c2", "name": "старый", "state": "exited"}]
    files = {"/": [{"name": "etc", "isDirectory": True}, {"name": "a b.txt", "isDirectory": False}, {"name": "bin", "isDirectory": False}], "/etc": []}
    texts = {"/a b.txt": {"content": base64.b64encode("Привет ```".encode()).decode(), "truncated": True}, "/bin": {"content": base64.b64encode(b"\0\1").decode()}}
    server = Server(**{
        "docker.getContainers": containers, "docker.getConfig": {"Env": ["A=1"]}, "docker.restartContainer": True, "docker.killContainer": True, "docker.removeContainer": True, "docker.listContainerFiles": lambda sent: files[sent["path"]],
        "docker.readContainerFile": lambda sent: texts[sent["path"]], "dockerDiskUsage.getDiskUsage": [{"type": "Images", "size": "12GB", "reclaimable": "4GB"}], "settings.cleanUnusedVolumes": True,
        "docker.getEvents": {"events": [{"Type": "container", "Action": "die", "time": 1_700_000_000, "Actor": {"ID": "abc", "Attributes": {"name": "веб", "exitCode": "1"}}}, None]},
    })
    with dokploy(data, server) as (p, s):
        view = do(p, s, "Docker", "Дом")
        assert titles(view) == ["Docker Cleanup", "Docker Events", "stack-x-web-1", "старый"]
        assert "Start Container" not in offers(p, s, "stack-x-web-1") and "Browse Files" not in offers(p, s, "старый")
        assert '"A=1"' in page(do(p, s, "View Config", "stack-x-web-1"))
        do(p, s, "Copy Config")
        assert json.loads(copied(p)) == {"Env": ["A=1"]}
        back(p, s)
        p.say["response"] = 0
        for title in ("Restart Container", "Kill Container", "Remove Container"):
            do(p, s, title, "stack-x-web-1")
        assert len(asked(p)) == 3 and not server.sent("docker.killContainer") and not server.sent("docker.restartContainer")
        p.say["response"] = 1
        assert said(do(p, s, "Kill Container", "stack-x-web-1")) == "Container Killed: stack-x-web-1" and server.sent("docker.killContainer") == [{"containerId": "c1"}]
        do(p, s, "Start Container", "старый", error="needs Dokploy v0.29.0 or later")
        view = do(p, s, "Browse Files", "stack-x-web-1")
        assert titles(view) == ["etc", "a b.txt", "bin"]
        assert empty(do(p, s, "Open Folder", "etc")) == ("Empty Folder", "/etc")
        back(p, s)
        view = do(p, s, "View File", "a b.txt")
        assert "Привет" in page(view) and "larger than 512 KB" in page(view)
        do(p, s, "Copy Path")
        assert copied(p) == "/a b.txt"
        back(p, s)
        assert "Binary File" in page(do(p, s, "View File", "bin")) and "Copy Content" not in offers(p, s)
        back(p, s)
        back(p, s)
        view = do(p, s, "Open", "Docker Cleanup")
        assert item(view, "Clean Unused Images")["subtitle"] == "12GB used, 4GB reclaimable"
        do(p, s, "Clean Unused Volumes", "Clean Unused Volumes")
        assert server.sent("settings.cleanUnusedVolumes") == [{}] and "cannot be undone" in asked(p)[-1]["message"]
        back(p, s)
        view = do(p, s, "Open", "Docker Events")
        assert side(view, "веб")[0] == "die" and server.sent("docker.getEvents") == [{"minutes": 15}]
        choose(p, s, "60")
        assert server.sent("docker.getEvents")[-1] == {"minutes": 60}
        assert row_facts(do(p, s, "Show Details", "веб"), "веб")["exitCode"] == "1"
        server.table.pop("docker.getEvents")
        view = choose(p, s, "5")
        assert "needs Dokploy v0.30.0 or later" in empty(view)[1] and view["root"]["props"]["searchBarAccessory"], "Another range can still be chosen"


def test_dokploy_destinations_and_users(data):
    server = Server(**{
        "destination.all": [{"destinationId": "s1", "name": "Ведро", "provider": "AWS", "secretAccessKey": "s3-secret", "createdAt": DAY}], "destination.create": {}, "destination.remove": True,
        "destination.testConnection": (400, {"message": "Command failed: rclone --s3-secret-access-key=new-secret\nERROR : AccessDenied for new-secret"}),
    })
    with dokploy(data, server, secrets=[KEY, "s3-secret", "new-secret"]) as (p, s):
        view = do(p, s, "S3 Destinations", "Дом")
        assert side(view, "Ведро")[0] == "AWS"
        do(p, s, "Add Destination", "Ведро")
        submit(p, s, "Create", error="Enter a name", secretAccessKey="new-secret")
        assert "secretAccessKey" not in wrong(p, s) and fields(p, s)["secretAccessKey"]["props"]["defaultValue"] == ""
        values = {"name": "Новое", "accessKey": "AK", "secretAccessKey": "new-secret", "bucket": "b", "region": "r", "endpoint": "https://s3.example"}
        p.say["response"] = 0
        submit(p, s, "Create", **values)
        assert "AccessDenied for •••" in asked(p)[0]["message"] and not server.sent("destination.create")
        p.say["response"] = 1
        view = submit(p, s, "Create", **values)
        assert said(view) == "Destination Created: Новое" and server.sent("destination.create") == [{**values, "provider": "AWS"}]
        do(p, s, "Delete Destination", "Ведро")
        assert server.sent("destination.remove") == [{"destinationId": "s1"}]
        back(p, s)
        view = do(p, s, "Users", "Дом")
        assert titles(view) == ["Аня", "b@team.example"] and side(view, "Аня")[:2] == ["owner", "2FA"] and side(view, "b@team.example")[1] == "No 2FA"


def test_dokploy_all_instances(data):
    first, second = Server(), Server("other-secret")
    second.projects = [{"projectId": "z", "name": "Чужой", "applications": [{"applicationId": "za", "name": "Блог", "applicationStatus": "idle"}]}]
    first.table |= {
        "deployment.allCentralized": [
            {"deploymentId": "d2", "title": "x", "status": "error", "createdAt": DAY, "application": {"applicationId": "app1", "name": "Сайт 🚀", "environment": {"environmentId": "e1", "name": "main", "project": {"projectId": "p1", "name": "Проект"}}}},
            {"deploymentId": "d1", "title": "y", "status": "done", "createdAt": "2026-01-01T00:00:00Z", "application": {"applicationId": "app1", "name": "Сайт 🚀", "environment": {}}}],
        "deployment.all": [], "deployment.queueList": [], "application.deploy": True}
    second.table["deployment.all"] = [{"deploymentId": "q", "title": "z", "status": "done", "createdAt": "2026-03-01T00:00:00Z"}]
    with dokploy(data, site=Dokploy(first, **{"dok.example": second}), secrets=[KEY, "other-secret"]) as (p, s):
        add_instance(p, s, "Второй", "https://dok.example", "other-secret")
        f, view = p.open("deploy-service")
        assert titles(view) == ["Сайт 🚀", "База", "Стек", "Кэш", "Блог"] and item(view, "Кэш")["subtitle"] == "Дом / Проект / staging" and item(view, "Блог")["subtitle"] == "Второй / Чужой"
        assert titles(p.search(f, "чужой")) == ["Блог"]
        p.search(f, "")
        do(p, f, "Deploy", "Сайт 🚀")
        do(p, f, "View Logs", "Стек")
        back(p, f)
        assert first.sent("application.deploy") == [{"applicationId": "app1"}]
        # What was used comes first the next time, and one broken instance does not hide the other.
        second.down = (503, {})
        f, view = p.open("deploy-service")
        assert titles(view)[:3] == ["Второй", "Стек", "Сайт 🚀"], titles(view)
        second.down = None
        assert "Блог" in titles(do(p, f, "Retry", "Второй"))
        d, view = p.open("deployments")
        assert titles(view) == ["Блог", "Сайт 🚀"] and side(view, "Сайт 🚀")[0] == "error"
        do(p, d, "Open in Dokploy", "Сайт 🚀")
        assert opened(p).endswith("/services/application/app1?tab=deployments")
        assert do(p, d, "View Deployments", "Сайт 🚀")["title"] == "Сайт 🚀 - Deployments"
        # Screens of one instance have a menu for the others.
        do(p, s, "Projects", "Дом")
        chosen = next(node["props"]["value"] for node in nodes(p.shows[s]["root"]["props"]["searchBarAccessory"]) if node["props"].get("title") == "Второй")
        assert titles(choose(p, s, chosen)) == ["Чужой"]
    with start("dokploy", data / "none") as p:
        for command in ("deploy-service", "deployments"):
            assert empty(p.open(command)[1])[0] == "No Instances Yet"


HEALTH = {"disk": {"usedBytes": 95e9, "totalBytes": 100e9}, "resources": {"memUsedBytes": 2e9, "memTotalBytes": 8e9}, "containers": {"containerCount": 7}}


def test_dokploy_menu_bar(data):
    server = Server(**{"docker.getServerHealth": lambda _: HEALTH})
    with dokploy(data, server) as (p, s):
        _, reply = p.open("menu-bar")
        assert reply["mode"] == "no-view" and "is now in the" in reply["message"] and called(p, "host.background.retain")[0]["durable"]
        assert menu(p)["title"] == "⚠" and "Дом: disk at 95%" in lines(p) and "Memory: 2.0 GB / 8.0 GB" in lines(p) and "Containers: 7" in lines(p)
        assert next(row for row in menu(p)["items"] if row["title"] == "Open Deployments")["commandName"] == "deployments"
        p.open("menu-bar", preferences={"diskThreshold": "99"})
        assert menu(p)["title"] == "" and "Needs Attention" not in lines(p)
        server.table["docker.getServerHealth"] = {"error": "ssh failed", "disk": {}}
        click(p, "Refresh Now")
        assert "Дом: ssh failed" in lines(p) and "Could not load health" in lines(p)
        click(p, "Extension Settings")
        assert called(p, "host.settings.open")
    with start("dokploy", data, Dokploy(server), secrets=[KEY]) as p:
        # After a restart of Tezbar the item comes back by itself.
        server.table["docker.getServerHealth"] = HEALTH
        p.request("background.activate", key="menu-bar", data={})
        s, _ = p.open("instances")
        until(p, s, lambda: called(p, "host.tray.set"), "The menu")
        assert "Containers: 7" in lines(p) and "Needs Attention" not in lines(p), "The limit from before still counts"
        click(p, "Remove This Item")
        assert called(p, "host.tray.remove") and called(p, "host.background.release")
        _, reply = p.open("menu-bar", preferences={"showIcon": False})
        assert "no longer" in reply["message"]


# --- Apple TV Remote --------------------------------------------------------------------------

NETFLIX, YOUTUBE, PRIME, SEARCH = "com.netflix.Netflix", "com.google.ios.youtube", "com.amazon.aiv.AIVApp", "com.apple.TVSearch"
PLAY_PAUSE, WAKE = 14, 13


def soon(condition, what):
    """Waits for something that happens in the television."""
    for _ in range(100):
        if condition():
            return
        time.sleep(0.05)
    raise AssertionError(f"{what} did not happen")


@contextmanager
def television(data, tv=None, pair=True, found=None, site=None):
    """The extension and an Apple TV in "the network", which is a list in a variable."""
    own = tv is None
    tv = tv or AppleTv()
    try:
        with start("apple-tv-remote", data, site, env={"TEZBAR_TEST_APPLE_TVS": json.dumps([tv.device()] if found is None else found)}) as p:
            if pair:
                s, _ = p.open("setup")
                do(p, s, "Pair", tv.name)
                assert said(submit(p, s, "Pair", pin=tv.pin)).startswith(f"Paired with {tv.name}")
                p.dispose(s)
            yield p, tv
    finally:
        if own:
            tv.stop()
    assert not tv.done("error"), tv.done("error")


def tell(p, command, error=None, preferences=None, **arguments):
    """Runs a command without a view and returns what it says."""
    reply = p.open(command, arguments=arguments, preferences=preferences, error=error)[1]
    return reply and reply["message"]


def grid_section(view):
    return next(node["props"]["title"] for node in nodes(view["root"]) if node["type"] == "Grid.Section")


def test_apple_tv_setup(data):
    tv = AppleTv()
    found = [tv.device(), {"name": "Спальня", "address": "127.0.0.2", "port": 9, "model": "J42dAP", "ids": []}, {"name": "MacBook", "address": "127.0.0.3", "port": 9, "model": "Mac14,2", "ids": []}]
    with television(data, tv, pair=False, found=found) as (p, _):
        s, view = p.open("setup")
        assert titles(view) == [tv.name, "Спальня"] and side(view, tv.name) == ["J305AP"], "Only Apple TVs are listed"
        do(p, s, "Pair", tv.name)
        assert tv.pins == 1
        submit(p, s, "Pair", error="exactly 4 digits", pin="12a4")
        submit(p, s, "Pair", error="Pairing Failed: The PIN was wrong.", pin="9999")
        assert not fields(p, s) and tv.wrong == 1 and not tv.clients, "A PIN is good for one attempt"
        do(p, s, "Show a New PIN")
        assert tv.pins == 2
        view = submit(p, s, "Pair", pin="1234")
        assert said(view).startswith(f"Paired with {tv.name}") and side(view, tv.name) == ["Paired", "J305AP"] and side(view, "Спальня") == ["J42dAP"]
        assert len(tv.clients) == 1
        assert titles(p.search(s, "спал")) == ["Спальня"]
        do(p, s, "Pair", "Спальня")
        assert "Couldn't Start Pairing" in page(p.shows[s]) and "Could not reach “Спальня”" in page(p.shows[s])
        back(p, s)
        p.search(s, "")
        assert titles(do(p, s, "Search Again", "Спальня")) == [tv.name, "Спальня"]
        # An unfinished question for a PIN ends with its view.
        do(p, s, "Pair", tv.name)
        assert tv.connected() == 1
        p.dispose(s)
        soon(lambda: not tv.connected(), "The end of the connection")
        assert '"keys"' not in json.dumps(p.replies)
    for file in (data / "store").rglob("*"):
        assert not file.is_file() or (b'"keys"' not in file.read_bytes() and tv.name.encode() not in file.read_bytes()), file.name
    tv.stop()


def test_apple_tv_by_address(data):
    with television(data, pair=False, found=[]) as (p, tv):
        s, view = p.open("setup")
        assert empty(view)[0] == "No Apple TVs Found"
        do(p, s, "Add by IP Address")
        submit(p, s, "Continue to Pairing", error="Enter the IP address")
        submit(p, s, "Continue to Pairing", error="not an IP address", address="127.0.0.1:80", port="70000")
        assert set(wrong(p, s)) == {"address", "port"}
        submit(p, s, "Continue to Pairing", address="127.0.0.1", port=str(tv.port))
        assert said(submit(p, s, "Pair", pin="1234")).startswith("Paired with Apple TV")
        assert tell(p, "home") == "Home" and tv.presses() == [HOME]


def test_apple_tv_buttons(data):
    with television(data) as (p, tv):
        for command, message, button in [
            ("up", "Up", UP), ("down", "Down", DOWN), ("left", "Left", LEFT), ("right", "Right", RIGHT), ("select", "Select", SELECT), ("back", "Back", MENU), ("home", "Home", HOME), ("play-pause", "Play/Pause", PLAY_PAUSE),
            ("volume-up", "Volume Up", 8), ("volume-down", "Volume Down", 9), ("control-center", "Control Center", 19), ("screensaver", "Screensaver", 11), ("sleep", "Apple TV Is Going to Sleep", 12), ("wake", "Apple TV Is Waking Up", WAKE),
            ("context-menu", "Context Menu", SELECT),
        ]:
            tv.log.clear()
            assert tell(p, command) == message and tv.presses() == [button], command
        tv.log.clear()
        assert tell(p, "app-switcher") == "App Switcher" and tv.presses() == [HOME, HOME]
        assert tell(p, "skip-forward") == "10 Seconds Forward" and tell(p, "skip-back") == "10 Seconds Back"
        assert [content for _, content in tv.done("_mcc")] == [{"_mcc": 7, "_skpS": 10.0}, {"_mcc": 7, "_skpS": -10.0}]
        tell(p, "type-text", error="Focus a text field", text="а")
        for text in ("Привет 🙂", LONG.strip()):
            tv.field = "старое"
            assert tell(p, "type-text", text=text) == "Text Sent to Apple TV" and tv.field == text
        soon(lambda: not tv.connected(), "The end of the connections")


def test_apple_tv_remote(data):
    with television(data) as (p, tv):
        tv.log.clear()
        s, view = p.open("remote")
        assert grid_section(view) == f"{tv.name} · Connected" and len(items(view, "Grid.Item")) == 30 and tv.presses() == [WAKE], "Opening the remote wakes the Apple TV"
        assert {"Up · W", "Play/Pause · Space", "Type · T"} <= set(titles(view, "Grid.Item"))
        tv.log.clear()
        assert do(p, s, "Up", "Up · W")["mode"] == "unchanged"
        do(p, s, "Hold", "Select · F")
        do(p, s, "Back (Backspace)", "Up · W")
        assert tv.presses() == [UP, SELECT, MENU]
        # Typed characters are buttons; what is deleted from the field is not.
        tv.log.clear()
        for text in ("w", "wd", "w", "wя", "wяss"):
            p.search(s, text)
        assert tv.presses() == [UP, RIGHT, DOWN, DOWN]
        tv.log.clear()
        view = p.search(s, "w t")
        assert tv.presses() == [UP, PLAY_PAUSE] and "text" in fields(p, s)
        submit(p, s, "Send Text", error="Couldn't Send Text", text="дюна")
        tv.field = ""
        assert said(submit(p, s, "Send Text")).startswith("Text Sent") and tv.field == "дюна" and tv.connected() == 1, "One connection for the whole view"
        assert grid_section(p.shows[s]) == f"{tv.name} · Connected"

        port = tv.port
        tv.stop()
        until(p, s, lambda: grid_section(p.shows[s]).endswith("Disconnected"), "The notice of the lost connection")
        do(p, s, "Up", "Up · W", error="Apple TV Unreachable")
        tv.start(port)
        assert grid_section(do(p, s, "Reconnect", "Up · W")).endswith(" · Connected")
        tv.log.clear()
        do(p, s, "Volume Up", "Volume Up · =")
        assert tv.presses() == [8]
        p.dispose(s)
        soon(lambda: not tv.connected(), "The end of the connection")


def test_apple_tv_moves(data):
    """After a restart the Apple TV listens on another port."""
    tv = AppleTv()
    with television(data, tv):
        pass
    tv.stop()
    tv.start()
    other = {"name": tv.name, "address": "127.0.0.1", "port": 9, "model": "J42dAP", "ids": ["CC:DD"]}
    with television(data, tv, pair=False, found=[other, tv.device()]) as (p, _):
        assert tell(p, "up") == "Up"
    # The new port was saved, so nothing has to be searched the next time.
    with television(data, tv, pair=False, found=[]) as (p, _):
        assert tell(p, "down") == "Down" and tv.presses() == [UP, DOWN]
    tv.stop()


def test_apple_tv_without_pairing(data):
    with television(data, pair=False) as (p, tv):
        tell(p, "up", error="No Apple TV Set Up")
        tell(p, "ask", error="No Apple TV Set Up", query="pause")
        s, view = p.open("remote")
        assert empty(view)[0] == "No Apple TV Set Up" and offers(p, s)[0] == "Reconnect"
        # Pairing from there leads back to a remote that works.
        do(p, s, "Set Up Apple TV")
        do(p, s, "Pair", tv.name)
        assert grid_section(submit(p, s, "Pair", pin="1234")).endswith(" · Connected")
        p.dispose(s)
        tv.clients.clear()
        tell(p, "up", error="Pairing Expired")
        assert empty(p.open("remote")[1])[0] == "Pairing Expired"
        tv.silent = True
        tell(p, "up", error="Apple TV Unreachable")
        tv.silent = False


def test_apple_tv_apps(data):
    with television(data) as (p, tv):
        tv.apps = {NETFLIX: "Netflix", "ru.kino": "Кинопоиск 🙂", "x.y": ""}
        s, view = p.open("launch-app")
        assert grid_section(view) == "Asking the Apple TV…" and "Disney+" in titles(view, "Grid.Item"), "Something to choose from at once"
        view = p.refresh(s)
        assert grid_section(view) == "Installed Apps" and titles(view, "Grid.Item") == ["Netflix", "x.y", "Кинопоиск 🙂"]
        assert p.refresh(s)["mode"] == "unchanged"
        assert titles(p.search(s, "кино"), "Grid.Item") == ["Кинопоиск 🙂"]
        tv.log.clear()
        assert said(do(p, s, "Open on Apple TV", "Кинопоиск 🙂")) == "Opened Кинопоиск 🙂" and tv.done("_launchApp") == [("_launchApp", {"_bundleID": "ru.kino"})]
        tv.refused.add("ru.kino")
        do(p, s, "Open on Apple TV", "Кинопоиск 🙂", error="Apple TV Refused")
        # The list is remembered, and stays when the Apple TV does not answer.
        s, view = p.open("launch-app")
        assert len(titles(view, "Grid.Item")) == 3
        tv.silent = True
        assert grid_section(p.refresh(s)).startswith("Apple TV Unreachable")
        tv.silent = False
        assert grid_section(do(p, s, "Refresh")) == "Installed Apps"


def test_apple_tv_ask(data):
    with television(data) as (p, tv):
        tv.apps = {NETFLIX: "Netflix", YOUTUBE: "YouTube"}
        def ask(query, error=None):
            return tell(p, "ask", error=error, query=query)
        assert ask("Pause") == "Pause" and ask("skip back 30") == "30 Seconds Back"
        assert [content for _, content in tv.done("_mcc")] == [{"_mcc": 2}, {"_mcc": 7, "_skpS": -30.0}]
        assert ask("what's playing?") == "Nothing is playing"
        tv.play(YOUTUBE, "Трейлер", offset=125.0)
        assert ask("what is on") == "Now playing: Трейлер in YouTube, 2:05 in"
        tv.play(YOUTUBE, "Трейлер", rate=0.0, offset=125.0)
        assert ask("whats playing") == "Now playing: Трейлер in YouTube, paused at 2:05"
        tv.play(empty=True)
        assert ask("what's on") == "Now playing: something the app doesn't name"
        tv.field = ""
        assert ask("type Дюна 🙂") == "Text Sent to Apple TV" and tv.field == "Дюна 🙂"
        assert ask("open netflix") == "Opened Netflix" and ask("yt") == "Opened YouTube" and ask("open https://tv.example/x") == "Link Sent to Apple TV"
        assert [content for _, content in tv.done("_launchApp")] == [{"_bundleID": NETFLIX}, {"_bundleID": YOUTUBE}, {"_urlS": "https://tv.example/x"}]
        ask("open ничего", error="Unknown App")
        ask("сделай что-нибудь", error="Didn't Understand That")
        ask("", error="Didn't Understand That")


def offer(provider, service, web_url, direct=None, kind="FLATRATE"):
    return {"monetizationType": kind, "standardWebURL": web_url, "deeplinkURL": direct, "package": {"technicalName": provider, "clearName": service}}


class JustWatch(Site):
    """The service that knows where a title can be watched, and YouTube."""

    def __init__(self, **shows):
        super().__init__({"POST apis.justwatch.com/graphql": self.find})
        self.shows, self.asked = shows, []

    def find(self, query, body, headers):
        asked = body["variables"]
        self.asked.append((asked["searchTitlesFilter"]["searchQuery"], asked["country"]))
        offers = self.shows.get(self.asked[-1][0])
        node = [{"node": {"content": {"title": self.asked[-1][0].title()}, "offers": offers}}] if offers else []
        return {"data": {"popularTitles": {"edges": node}}}


def test_apple_tv_plays_by_link(data):
    direct, page_of_show = "aiv://aiv/watch?gti=1", "https://watch.example/detail?gti=1"
    site = JustWatch(boys=[offer("itunes", "Apple TV Store", "https://tv.example/boys", kind="BUY"), offer("amazonprime", "Amazon Prime Video", page_of_show, direct)], film=[offer("kino", "Кино", "https://kino.example/film", kind="RENT")])
    with television(data, site=site) as (p, tv):
        tv.apps = {PRIME: "Prime Video"}
        def ask(query, **preferences):
            tv.log.clear()
            tv.report = None
            return tell(p, "ask", query=query, preferences=preferences)
        tv.launched = lambda target: tv.play(PRIME, "Серия 1", offset=61.0) if target.startswith("aiv:") else None
        assert ask("play boys") == "Playing Boys in Prime Video (Серия 1), 1:01 in"
        assert tv.done("_launchApp") == [("_launchApp", {"_urlS": direct})] and tv.presses() == [SELECT], "tvOS asks before it follows such a link"
        assert ask("watch Boys on prime").startswith("Playing Boys") and site.asked == [("boys", "US")], "An answer is kept for a day"
        assert ask("play boys", searchAutomation="open", country="au") == "Opened Boys in Amazon Prime Video" and site.asked[-1] == ("boys", "AU")
        assert tv.done("_launchApp") == [("_launchApp", {"_urlS": page_of_show})] and tv.presses() == []
        tv.refused.add(direct)
        tv.launched = lambda target: tv.play(PRIME, "Boys") if target == page_of_show else None
        assert ask("play boys") == "Playing Boys in Prime Video"
        tv.refused.clear()
        tv.launched = lambda _: None
        assert ask("play boys") == "Opened Boys in Amazon Prime Video, but it didn't start playing. It may need a profile or a sign-in." and tv.presses() == [SELECT, SELECT]
        assert ask("play film") == "Opened Film in Кино. It's available to buy or rent there."


def test_apple_tv_youtube(data):
    site, channel = JustWatch(), "UC" + "a" * 22
    site.table |= {
        "GET www.youtube.com/results": f'{{"videoId":"short"}},{{"videoId":"abcdefghi-_"}},{{"channelId":"{channel}"}}', f"GET www.youtube.com/channel/{channel}/videos": '{"videoId":"NEWESTvideo"}',
        "GET www.youtube.com/oembed": lambda query, *_: {"title": "Ролик 🙂" if query["url"].endswith("abcdefghi-_") else "Новый", "author_name": "Канал"}}
    with television(data, site=site) as (p, tv):
        tv.launched = lambda target: tv.play(YOUTUBE, "x") if target.startswith("youtube:") else None
        assert tell(p, "ask", query="play дюна трейлер on youtube") == "Playing “Ролик 🙂” by Канал on YouTube"
        assert site.sent("GET www.youtube.com/results")[0][1] == {"search_query": "дюна трейлер"} and not site.asked
        assert tv.done("_launchApp") == [("_launchApp", {"_urlS": "youtube://www.youtube.com/watch?v=abcdefghi-_"})]
        tv.launched, tv.report = lambda _: None, None
        assert tell(p, "ask", query="play the latest NASA video") == "Opened “Новый” by Канал on YouTube, but it didn't start playing."
        site.table["GET www.youtube.com/results"] = "<html>"
        tell(p, "ask", error="Couldn't find a YouTube channel called “NASA”", query="play the latest NASA video")


def test_apple_tv_search(data):
    site = JustWatch()
    with television(data, site=site) as (p, tv):
        tv.apps = {"ru.kino": "Кинопоиск"}
        typed = []

        def launched(target):
            tv.field = "" if target == SEARCH else None

        def pressed(button):
            if tv.field is not None and button == DOWN:
                typed.append(tv.field)
                tv.field = None
            elif button == SELECT and tv.presses().count(SELECT) == 2:
                tv.play("ru.kino", "Дюна")
        tv.launched, tv.pressed = launched, pressed

        def ask(query, error=None, **preferences):
            tv.log.clear()
            tv.report = None
            return tell(p, "ask", error=error, query=query, preferences=preferences)
        assert ask("play Дюна") == "Playing Дюна in Кинопоиск" and typed == ["Дюна"] and tv.presses() == [DOWN, DOWN, SELECT, SELECT]
        assert ask("play Дюна", searchAutomation="open") == "Opened “Дюна”. Pick your streaming app on the title page." and tv.presses() == [DOWN, DOWN, SELECT]
        assert ask("play Дюна", searchAutomation="type") == "Typed “Дюна” into Apple TV Search. Pick the result on screen." and tv.presses() == [] and tv.field == "Дюна"
        # The search never gets the focus.
        tv.launched, tv.field = lambda _: None, None
        ask("play Дюна", error="Couldn't find “Дюна” or a matching app")
        # Without an answer from the service that knows the titles, the search is still there.
        site.down, tv.launched = (500, ""), launched
        assert ask("play Нечто").startswith("Playing Нечто in Кинопоиск")


def test_apple_tv_search_inside_apps(data):
    site = JustWatch(dark=[offer("netflix", "Netflix", "https://netflix.example/1")])
    with television(data, site=site) as (p, tv):
        tv.apps = {NETFLIX: "Netflix", "com.spotify.client": "Spotify"}

        def ask(query, **preferences):
            tv.log.clear()
            tv.report = None
            return tell(p, "ask", query=query, preferences=preferences)

        def netflix(profile):
            """Down goes to the field and leaves it again; a choice of profiles has to be passed first."""
            screen = {"profile": profile}

            def pressed(button):
                if button == SELECT and screen["profile"]:
                    screen["profile"] = False
                elif button == DOWN and not screen["profile"]:
                    tv.field = "" if tv.field is None else None
                elif button == SELECT:
                    tv.play(empty=True)
            tv.pressed, tv.launched, tv.field = pressed, lambda _: None, None
        netflix(False)
        assert ask("play dark on netflix") == "Playing “Dark”"
        assert tv.presses() == [MENU] * 6 + [DOWN, DOWN, LEFT, LEFT, RIGHT, SELECT] and tv.done("_launchApp") == [("_launchApp", {"_bundleID": NETFLIX})] * 2, "Netflix ignores links"
        netflix(True)
        assert ask("play dark", searchAutomation="open") == "Opened “Dark” in Netflix"
        assert tv.presses() == [MENU] * 6 + [DOWN, UP, SELECT, UP, UP, DOWN, DOWN, LEFT, LEFT, RIGHT, SELECT]
        known = len(site.asked)
        tv.pressed, tv.launched = lambda _: None, lambda _: setattr(tv, "field", "")
        assert ask("play Imagine on Spotify", searchAutomation="type") == "Typed “Imagine” into Spotify search. Pick the result on screen." and tv.field == "Imagine"
        tv.launched, tv.field = lambda _: None, None
        assert ask("play Imagine on Spotify") == "Opened Spotify. Search for “Imagine” there." and len(site.asked) == known, "Music is not asked for there"


def test_apple_tv_menu_bar(data):
    with television(data, pair=False) as (p, tv):
        assert "is now in the" in tell(p, "menubar") and lines(p)[0] == "Set up Apple TV" and menu(p)["items"][0]["commandName"] == "setup"
        s, _ = p.open("setup")
        do(p, s, "Pair", tv.name)
        submit(p, s, "Pair", pin="1234")
        until(p, s, lambda: lines(p)[0] == f"Open Full Remote ({tv.name})", "The new menu")
        p.dispose(s)
        tv.apps = {NETFLIX: "Netflix"}
        assert tell(p, "ask", query="open netflix") == "Opened Netflix"
        click(p, "Up")
        click(p, "Skip Back 10s")
        assert tv.presses() == [UP] and tv.done("_mcc") == [("_mcc", {"_mcc": 7, "_skpS": -10.0})]
        click(p, "Open App", "Netflix")
        assert len(tv.done("_launchApp")) == 2
        # A click that failed says so in the menu, and the next good one takes that away.
        tv.silent = True
        failed = next(row["id"] for row in menu(p)["items"] if row["title"] == "Sleep")
        p.request("background.event", resourceId="menubar", actionId=failed, error="Apple TV Unreachable")
        assert lines(p)[0].startswith("Apple TV Unreachable")
        tv.silent = False
        click(p, "Wake")
        assert lines(p)[0].startswith("Open Full Remote")
        click(p, "Remove This Item")
        assert called(p, "host.tray.remove") == [{"resourceId": "menubar"}]


if __name__ == "__main__":
    run(globals())
