"""Protocol tests for the productivity-03 lane. Run through tools/verify.py.

Every test has its own home folder. Windows, Chrome and the lamp program are stand-ins and services
answer from a local server, so nothing real is opened, moved, switched or changed.
"""
import base64
from contextlib import contextmanager
import functools
import json
import os
from pathlib import Path
import sys
import traceback
from urllib.parse import parse_qs

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, mac_only, run, titles, web, windows_only  # noqa: E402

BINS = sys.argv[1]
LONG = "Очень длинная строка 🎬 " * 400
NOBODY = "http://127.0.0.1:9"


def effects(more):
    names = ("shell.open", "settings.open", "clipboard.write", "window.visibility", "audio.play")
    known = {f"host.{name}": True for name in names}
    known["host.dialog.confirm"] = {"response": 1}
    known["host.clipboard.read"] = {"text": ""}
    return {**known, **more}


@contextmanager
def extension(slug, data, routes=None, extra=None):
    """A running port with a local server. `routes(host, path, query, headers)` is only asked
    while the returned `down` list is empty; otherwise `down[0]` is the answer."""
    down = []
    home, world = data / "home", data / "world.json"
    home.mkdir(exist_ok=True)
    if not world.exists():
        world.write_text("{}", encoding="utf-8")

    def answer(method, host, path, query, headers, body):
        if down:
            return down[0]
        query = {k: v[0] for k, v in parse_qs(query, keep_blank_values=True).items()}
        headers = {k.lower(): v for k, v in headers.items()}
        headers.update(method=method, raw=body)
        return routes(host, path, query, headers)

    with web(answer) as (origin, seen):
        env = {"TEZBAR_W17_HOME": str(home), "TEZBAR_SYSTEM_FIXTURE": str(world)}
        with Port(BINS, LANE, slug, data / "store", effects(extra or {}), origin if routes else NOBODY, env) as port:
            yield port, seen, down


def located(test):
    """A failed check without a message says at least where it is."""
    @functools.wraps(test)
    def wrapped(data):
        try:
            test(data)
        except AssertionError as error:
            places = [f"{f.lineno}: {f.line}" for f in traceback.extract_tb(error.__traceback__) if f.filename == __file__]
            raise AssertionError(f"line {places[-1]} {error}") from error
    return wrapped


def said(view):
    """Title and description of the message on an empty screen."""
    props = items(view, "List.EmptyView")[0]
    return props["title"] + " | " + props["description"]


def press(port, session, view, title, item=None, /, **values):
    return port.act(session, action(view, title, item), **values)


def names(view, item=None):
    return [a["title"] for a in view["actions"] if item is None or a["id"] in item["actionIds"]]


def menu(view):
    return view["root"]["props"]["searchBarAccessory"]


def choose(port, session, view, value):
    node = menu(view)
    assert value in [option["props"]["value"] for option in node["children"]]
    return port.act(session, node["props"]["actionId"], value=value)


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def facts(node):
    """Label texts of a detail page or of the panels beside the rows."""
    kinds = ("Detail", "List.Item.Detail")
    return {n["title"]: n["text"] for kind in kinds for n in items(node, f"{kind}.Metadata.Label")}


def fields(view):
    """The fields of a form by their ids."""
    return {n["props"]["id"]: n["props"] for n in view["root"]["children"] if n["props"].get("id")}


def toast(reply):
    """All texts of the notices of a reply."""
    return " | ".join(" ".join(filter(None, [e.get("title"), e.get("message")])) for e in reply.get("effects") or [])


def sent(port, method):
    return [params for name, params in port.calls if name == f"host.{method}"]


def sections(view):
    return [node["props"].get("title") for node in view["root"]["children"] if node["type"] in ("List.Section", "Grid.Section")]


def failures_recover(port, session, down, attempt, expected):
    """Every kind of failure is a screen with Refresh, and Refresh works once the service does."""
    for reply, reason in [((500, "x"), "HTTP 500"), ((429, "x"), ""), ((200, "<html>"), ""), ((200, ""), "")]:
        down[:] = [reply]
        view = attempt()
        assert reason in said(view) and "Refresh" in names(view), (reply, said(view))
    down.clear()
    view = press(port, session, view, "Refresh")
    assert expected in json.dumps(view, ensure_ascii=False), view
    return view


# ---- Time ----

def test_time(data):
    with extension("time", data) as (port, _, _):
        session, view = port.open("index")
        clock = view["root"]["props"]["markdown"]
        assert len(clock) == 10 and clock.startswith("# ") and clock.count(":") == 2, clock
        reply = port.refresh(session)
        assert reply["mode"] == "unchanged" or reply["root"]["props"]["markdown"] > clock or "00:00" in str(reply)
        command = port.manifest["commands"][0]
        assert command["refreshMs"] == 1000


# ---- Markdown Table to Excel ----

def test_markdown_table(data):
    with extension("md-to-excel", data) as (port, _, _):
        session, view = port.open("md-to-excel")
        (submit,) = [a["title"] for a in view["actions"] if a["kind"] == "submit-form"]
        table = "| Имя | Notes |\n|:---|---:|\n| Анна 🌍 | a \\| b |\n| Bob | one<br>two |\n"
        reply = press(port, session, view, submit, input=table)
        assert "3 rows" in toast(reply), reply
        assert sent(port, "clipboard.write")[-1]["text"] == "Имя\tNotes\nАнна 🌍\ta | b\nBob\t\"one\ntwo\""
        for bad in ("", "no table here", LONG):
            port.act(session, action(view, submit), input=bad, error="no Markdown table")
        assert len(sent(port, "clipboard.write")) == 1
    refused = {"host.clipboard.write": False}
    with extension("md-to-excel", data, extra=refused) as (port, _, _):
        session, view = port.open("md-to-excel")
        port.act(session, action(view, submit), input=table, error="could not write")


# ---- Logitech Litra ----

LITRA = r'''
import json, os, sys
folder = os.path.dirname(os.path.abspath(__file__))
state = json.load(open(os.path.join(folder, "lamps.json"), encoding="utf-8"))
arguments = sys.argv[1:]
with open(os.path.join(folder, "calls.jsonl"), "a", encoding="utf-8") as log:
    log.write(json.dumps([os.environ.get("LITRA_DISABLE_UPDATE_CHECK"), *arguments]) + "\n")
if state.get("fail"):
    sys.stderr.write(state["fail"] + "\n"); sys.exit(1)
if arguments == ["--version"]:
    print("litra " + state["version"]); sys.exit()
if arguments == ["devices", "--json"]:
    print(state.get("raw") or json.dumps(state["lamps"])); sys.exit()
for lamp in state["lamps"]:
    if lamp["device_path"] == arguments[-1] and arguments[0] == "toggle":
        lamp["is_on"] = not lamp["is_on"]
json.dump(state, open(os.path.join(folder, "lamps.json"), "w", encoding="utf-8"))
'''


def fake_litra(data):
    """A program that answers like litra. Returns its path, a way to change it, and its calls."""
    folder = data / "litra tool"
    folder.mkdir()
    script = folder / "litra.py"
    script.write_text(LITRA, encoding="utf-8")
    if os.name == "nt":
        program = folder / "litra.cmd"
        program.write_text(f'@"{sys.executable}" -IB "{script}" %*\n', encoding="utf-8")
    else:
        program = folder / "litra"
        program.write_text(f"#!{sys.executable} -IB\n" + LITRA, encoding="utf-8")
        program.chmod(0o755)
    lamp = {"device_type": "glow", "device_type_display": "Litra Glow", "device_path": "usb:1", "is_on": False,
            "has_back_side": False, "brightness_in_lumen": 100, "temperature_in_kelvin": 4500}
    beam = {**lamp, "device_type": "beam_lx", "device_type_display": "Litra Beam LX", "device_path": "usb:2",
            "has_back_side": True, "is_back_on": False, "back_brightness_percentage": 30}
    good = {"version": "3.2.0", "lamps": [lamp, beam]}

    def change(**new):
        (folder / "lamps.json").write_text(json.dumps({**good, **new}), encoding="utf-8")

    def calls():
        log = folder / "calls.jsonl"
        return [json.loads(line) for line in log.read_text(encoding="utf-8").splitlines()] if log.exists() else []
    change()
    return str(program), change, calls


def test_litra_lamps_and_presets(data):
    program, change, calls = fake_litra(data)
    settings = {"litraBinaryPath": program}
    with extension("logitech-litra", data) as (port, _, _):
        for path, reason in (("", "command line tool"), (str(data / "missing"), "no program")):
            session, view = port.open("manage-devices", preferences={"litraBinaryPath": path})
            assert reason in said(view) and "Open Settings" in names(view)
        press(port, session, view, "Open Settings")
        press(port, session, view, "How to Install litra")
        assert sent(port, "settings.open") and "litra-rs" in sent(port, "shell.open")[-1]["target"]

        session, view = port.open("manage-temperature-presets", preferences=settings)
        assert len(items(view)) == 39 and not calls()
        row = next(i for i in items(view) if i["title"] == "4000 K")
        view = press(port, session, view, "Enable", row)
        row = next(i for i in items(view) if i["title"] == "4000 K")
        assert row["accessories"] == [{"text": "Enabled"}] and names(view, row) == ["Disable"]
        session, view = port.open("manage-brightness-presets", preferences=settings)
        assert titles(view)[0] == "10%"
        view = press(port, session, view, "Enable", items(view)[4])

        session, view = port.open("manage-devices", preferences=settings)
        glow, beam = items(view)
        assert glow["title"] == "Litra Glow" and glow["accessories"][0]["text"] == "Off · 100 lm · 4500 K"
        assert beam["accessories"][1]["text"] == "Back Off · 30%"
        assert names(view, glow)[:3] == ["Turn On", "Set Temperature to 4000 K", "Set Brightness to 50%"]
        assert "Make Back Light Red" in names(view, beam) and "Make Back Light Red" not in names(view, glow)
        view = press(port, session, view, "Turn On", glow)
        assert toast(view) == "Litra Glow is on" and "Turn Off" in names(view)
        assert calls()[-3] == ["1", "toggle", "--device-path", "usb:1"]
        view = press(port, session, view, "Set Back Light to 50%", items(view)[1])
        assert calls()[-3] == ["1", "back-brightness", "--percentage", "50", "--device-path", "usb:2"]
        toggles = [c for c in calls() if "toggle" in c]
        assert len(toggles) == 1
        port.refresh(session)
        port.dispose(session)
        assert [c for c in calls() if "toggle" in c] == toggles


def test_litra_problems(data):
    program, change, _ = fake_litra(data)
    with extension("logitech-litra", data) as (port, _, _):
        for new, reason in (({"version": "1.0.0"}, "too old"), ({"version": "x"}, "not the litra"), ({"raw": "{"}, "could not be read"),
                            ({"fail": "No permission\nmore"}, "No permission"), ({"lamps": []}, "No Lamps Found")):
            change(**new)
            session, view = port.open("manage-devices", preferences={"litraBinaryPath": program})
            assert reason in said(view), (new, said(view))
        change()
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["Litra Glow", "Litra Beam LX"]
        change(fail="Lamp is gone")
        port.act(session, action(view, "Turn On", items(view)[0]), error="Lamp is gone")


# ---- Obsidian Clippings ----

def article(host, path, _query, _headers):
    assert host == "news.example"
    if path == "/long":
        return 200, "<p>" + "слово " * 2000 + "</p>", {"Content-Type": "text/html; charset=utf-8"}
    page = "<html><title>x</title><body><script>bad()</script><p>Первый абзац 🌤</p><p>Second [[link]]</p></body></html>"
    return 200, page, {"Content-Type": "text/html; charset=utf-8"}


def test_clippings(data):
    vault = data / "Хранилище"
    vault.mkdir()
    settings = {"vault": str(vault), "aiPrompt": "Summarize in one line:"}
    form = dict(urlField="https://news.example/a", titleField="A: заметка?", folderField="Статьи/2026", tagField="news, чтение",
                commentField="Мой комментарий", extractContent=False)
    prompts = []

    def ai(params):
        prompts.append(params["prompt"])
        return "Краткий итог" if len(prompts) < 3 else RuntimeError("no provider")

    with extension("obs-clippings", data, article, {"host.ai.ask": ai}) as (port, seen, down):
        _, view = port.open("index", preferences={**settings, "vault": str(data / "none")})
        assert "does not exist" in said(view) and "Open Settings" in names(view)
        _, view = port.open("index", preferences={**settings, "aiPrompt": ""})
        assert "summarize" in said(view)
        session, view = port.open("index", preferences=settings)
        assert set(fields(view)) == set(form)
        for wrong, reason in (({"urlField": "news"}, "full address"), ({"titleField": " "}, "title"), ({"tagField": ""}, "at least one tag"),
                              ({"tagField": "a b"}, "cannot be a tag"), ({"folderField": "../out"}, "inside")):
            port.act(session, action(view, "Create Clipping"), **{**form, **wrong}, error=reason)
        assert not list(vault.iterdir()) and not seen
        reply = press(port, session, view, "Create Clipping", **form)
        note = vault / "Статьи" / "2026" / "A_ заметка_.md"
        text = note.read_text(encoding="utf-8")
        assert "Saved A_ заметка_.md" in toast(reply) and "> **Tags:** #news #чтение" in text and "Мой комментарий" in text
        assert not seen and not prompts and "AI Summary" not in text
        press(port, session, view, "Create Clipping", **{**form, "extractContent": True})
        text = (note.parent / "A_ заметка_ 2.md").read_text(encoding="utf-8")
        assert "Краткий итог" in text and "Первый абзац 🌤" in text and "bad()" not in text and "[[link]]" not in text
        assert len(prompts) == 1 and prompts[0].startswith("Summarize in one line:") and "Первый абзац" in prompts[0]
        reply = press(port, session, view, "Create Clipping", **{**form, "extractContent": True, "urlField": "https://news.example/long"})
        assert "too long" in toast(reply) and len(prompts) == 1
        prompts.append("")
        reply = press(port, session, view, "Create Clipping", **{**form, "extractContent": True})
        assert "did not answer" in toast(reply)
        down[:] = [(500, "x")]
        reply = press(port, session, view, "Create Clipping", **{**form, "extractContent": True})
        assert "HTTP 500" in toast(reply) and len(list(note.parent.iterdir())) == 5


# ---- Link Bundles ----

def new_bundle(**more):
    return {"title": "Утро ☕", "description": "news", "links": "example.com/a\nhttps://b.example/", "openInDefaultBrowser": True,
            "newWindow": False, "incognito": False, "chromeProfile": "Default", **more}


def test_link_bundles(data):
    answers = [{"response": 0}, {"response": 1}]
    opened = []

    def browser(params):
        opened.append(params["target"])
        return "c.example" not in params["target"]

    extra = {"host.dialog.confirm": lambda _p: answers.pop(0), "host.shell.open": browser}
    with extension("link-bundles", data, extra=extra) as (port, _, _):
        session, view = port.open("search-link-bundles")
        assert "No Bundles Yet" in said(view)
        session, view = port.open("create-link-bundle", preferences={"defaultNewWindow": True})
        form = fields(view)
        assert form["newWindow"]["defaultValue"] is True and form["incognito"]["defaultValue"] is False
        for wrong, reason in (({"title": ""}, "title"), ({"links": ""}, "at least one link"), ({"links": "javascript:alert(1)"}, "not a web address")):
            port.act(session, action(view, "Save Bundle"), **new_bundle(**wrong), error=reason)
        view = press(port, session, view, "Save Bundle", **new_bundle())
        assert toast(view) == "Bundle saved" and titles(view) == ["Утро ☕"]
        assert [a["text"] for a in items(view)[0]["accessories"]] == ["Default browser", "2 links"]

        session, view = port.open("create-link-bundle")
        port.act(session, action(view, "Save Bundle"), **new_bundle(title="УТРО ☕"), error="already a bundle")
        press(port, session, view, "Save Bundle", **new_bundle(title="Broken", description="", links="https://a.example\nhttps://c.example"))

        session, view = port.open("search-link-bundles")
        assert titles(view) == ["Broken", "Утро ☕"]
        assert "Opened Утро ☕" in toast(press(port, session, view, "Open Bundle", items(view)[1]))
        assert opened == ["https://example.com/a", "https://b.example/"]
        port.act(session, action(view, "Open Bundle", items(view)[0]), error="Opened 1 of 2")
        view = port.search(session, "утр")
        assert titles(view) == ["Утро ☕"]
        assert "No Matching Bundles" in said(port.search(session, LONG))
        view = port.search(session, "")
        view = press(port, session, view, "Edit Bundle", items(view)[1])
        assert fields(view)["links"]["defaultValue"] == "https://example.com/a\nhttps://b.example/"
        view = press(port, session, view, "Save Bundle", **new_bundle(title="Вечер"))
        assert titles(view) == ["Broken", "Вечер"]
        assert press(port, session, view, "Delete Bundle", items(view)[0])["mode"] == "unchanged"
        view = press(port, session, view, "Delete Bundle", items(view)[0])
        assert titles(view) == ["Вечер"] and "Broken" in sent(port, "dialog.confirm")[-1]["title"]
    with extension("link-bundles", data) as (port, _, _):
        assert titles(port.open("search-link-bundles")[1]) == ["Вечер"]


def chrome_bundles(data, folder):
    """Opens bundles in a pretend Chrome. Returns what it was started with."""
    profiles = data / "profiles"
    profiles.mkdir()
    (profiles / "Local State").write_text(json.dumps({"profile": {"info_cache": {
        "Default": {"name": "Ann"}, "Profile 2": {"name": "Работа"}}}}), encoding="utf-8")
    settings = {"chromeApplicationDirectory": str(folder), "chromeProfilesDirectory": str(profiles)}
    with extension("link-bundles", data) as (port, _, _):
        session, view = port.open("create-link-bundle", preferences=settings)
        options = [n["props"]["title"] for f in view["root"]["children"] if f["type"] == "Form.Dropdown" for n in f["children"]]
        assert options == ["Ann", "Работа"]
        bundle = new_bundle(openInDefaultBrowser=False, newWindow=True, chromeProfile="Profile 2")
        view = press(port, session, view, "Save Bundle", **bundle)
        assert items(view)[0]["accessories"][0]["text"] == "Работа"
        assert "in Chrome" in toast(press(port, session, view, "Open Bundle"))
        session, view = port.open("search-link-bundles", preferences={**settings, "chromeApplicationDirectory": str(data / "empty")})
        port.act(session, action(view, "Open Bundle"), error="Chrome was not found")
        assert not sent(port, "shell.open")
    (start,) = json.loads((data / "world.json").read_text(encoding="utf-8"))["log"]
    assert start["arguments"] == ["--new-window", "--profile-directory=Profile 2", "https://example.com/a", "https://b.example/"]
    return start["start"]


@windows_only
def test_bundles_open_in_chrome_on_windows(data):
    folder = data / "Chrome"
    folder.mkdir()
    (folder / "chrome.exe").write_bytes(b"")
    assert chrome_bundles(data, folder).endswith("chrome.exe")


@mac_only
def test_bundles_open_in_chrome_on_macos(data):
    folder = data / "Apps"
    (folder / "Google Chrome.app").mkdir(parents=True)
    assert chrome_bundles(data, folder).endswith("Google Chrome.app")


# ---- Memo ----

TOKEN = "ntn_synthetic_secret"


def notion(calls):
    page = {"object": "page", "id": "aaaa-1", "icon": {"type": "emoji", "emoji": "🐪"},
            "properties": {"title": {"type": "title", "title": [{"plain_text": "Дневник"}]}}}
    base = {"object": "data_source", "id": "bbbb-2", "title": [{"plain_text": "Links"}],
            "properties": {"Tags": {"type": "multi_select"}, "Название": {"type": "title", "title": {}}}}

    def answer(host, path, _query, headers):
        if host == "site.example":
            return 200, "<title>Страница &amp; сайт</title>", {"Content-Type": "text/html"}
        assert host == "api.notion.com" and headers["notion-version"] == "2026-03-11", (host, headers)
        if headers["authorization"] != f"Bearer {TOKEN}":
            return 401, {"message": "API token is invalid."}
        body = json.loads(headers["raw"])
        calls.append((headers["method"], path, body))
        if path == "/v1/search":
            wanted = (body.get("query") or "").lower()
            return 200, {"results": [r for r in (page, base) if wanted in json.dumps(r, ensure_ascii=False).lower()]}
        return 200, {"object": "ok"}
    return answer


def test_memo_saves_to_a_page(data):
    calls = []
    answers = [{"response": 0}, {"response": 1}]
    extra = {"host.clipboard.read": {"text": "Купить молоко 🥛\nand bread"}, "host.dialog.confirm": lambda _p: answers.pop(0)}
    with extension("memo", data, notion(calls), extra) as (port, seen, down):
        session, view = port.open("index")
        assert set(fields(view)) == {"token"} and not seen
        port.act(session, action(view, "Connect"), token="", error="whole secret token")
        port.act(session, action(view, "Connect"), token="ntn_wrong", error="did not accept")
        view = press(port, session, view, "Connect", token=f" {TOKEN} ")
        assert "connected" in toast(view) and fields(view)["content"]["defaultValue"] == "Купить молоко 🥛\nand bread"
        port.act(session, action(view, "Choose a Page"), content=" ", title="", error="no text")
        view = press(port, session, view, "Choose a Page", content="Купить молоко 🥛", title="")
        assert titles(view) == ["Дневник", "Links"] and sections(view) == ["Recently Edited"]
        view = port.search(session, "дневник")
        assert titles(view) == ["Дневник"] and calls[-1][2]["query"] == "дневник"
        assert "No Pages Found" in said(port.search(session, "zzz"))
        attempts = iter("abcd")
        view = failures_recover(port, session, down, lambda: port.search(session, f"дневник{next(attempts)}"[:7]), "Дневник")
        saves = len(calls)
        view = press(port, session, view, "Append to Page", items(view)[0])
        assert toast(view) == "Saved to Дневник" and len(calls) == saves + 1
        method, path, body = calls[-1]
        assert (method, path) == ("PATCH", "/v1/blocks/aaaa-1/children")
        assert body["children"][0]["paragraph"]["rich_text"][0]["text"] == {"content": "Купить молоко 🥛", "link": None}
        assert TOKEN not in json.dumps(view)
        for file in (data / "store").rglob("*"):
            assert not file.is_file() or TOKEN.encode() not in file.read_bytes(), file

        # The page is remembered, and shown first the next time.
        session, view = port.open("save_to_last")
        assert view["title"] == "Save to Last Notion Page" and "Дневник" in json.dumps(view, ensure_ascii=False)
        down[:] = [(404, {"message": "x"})]
        port.act(session, action(view, "Save"), content="b", title="", error="shared with your connection")
        down[:] = [(400, {"message": "body is wrong"})]
        port.act(session, action(view, "Save"), content="b", title="", error="body is wrong")
        down.clear()
        assert toast(press(port, session, view, "Save", content="b", title="")) == "Saved to Дневник"
        view = press(port, session, view, "Choose Another Page", content="b", title="")
        assert sections(view) == ["Last Used", "Recently Edited"]
        view = back(port, session, view)

        assert press(port, session, view, "Disconnect Notion")["mode"] == "unchanged"
        view = press(port, session, view, "Disconnect Notion")
        assert set(fields(view)) == {"token"} and len(sent(port, "dialog.confirm")) == 2


def test_memo_saves_links_to_a_database(data):
    calls = []
    with extension("memo", data, notion(calls), {"host.clipboard.read": {"text": "https://site.example/a"}}) as (port, seen, down):
        session, view = port.open("save_to_last")
        view = press(port, session, view, "Connect", token=TOKEN)
        assert "Choose a Page" in names(view) and "Save" not in names(view)
        view = press(port, session, view, "Choose a Page", content="https://site.example/a", title="")
        view = press(port, session, view, "Save as New Page", items(view)[1])
        method, path, body = calls[-1]
        assert (method, path) == ("POST", "/v1/pages") and body["parent"] == {"type": "data_source_id", "data_source_id": "bbbb-2"}
        assert body["properties"]["Название"]["title"][0]["text"]["content"] == "Страница & сайт"
        assert body["children"][1]["bookmark"]["url"] == "https://site.example/a"
        down[:] = [(401, {})]
        view = port.act(session, action(view, "Choose Another Page"), content="x", title="t")
        assert "Connect Again" in names(view) and "Refresh" in names(view)
    # A clipboard that cannot be read leaves the form empty.
    with extension("memo", data, notion(calls), {"host.clipboard.read": RuntimeError("no")}) as (port, _, _):
        _, view = port.open("index")
        assert fields(view)["content"]["defaultValue"] == ""


# ---- Paperless-ngx ----

SERVER = {"paperlessURL": "http://paper.example:8000/", "apiToken": "paper-secret"}


def paperless(uploads):
    documents = [{"id": 7, "title": "Договор 📄", "created": "2026-03-04", "added": "2026-03-05T10:00:00Z", "modified": "2026-03-06T10:00:00Z",
                  "correspondent": 1, "document_type": 2, "tags": [3, 99]},
                 {"id": 8, "title": LONG, "created": None, "correspondent": None, "document_type": None, "tags": None}, {"odd": True}]

    def answer(host, path, query, headers):
        assert host.startswith("paper.example") and headers["authorization"] == "Token paper-secret", (host, headers)
        named = {"/api/correspondents/": [(1, "Банк")], "/api/document_types/": [(2, "Contract")],
                 "/api/tags/": [(3, "Важно"), (4, "Важно"), (5, "home")]}
        if path in named:
            return 200, {"results": [{"id": number, "name": name} for number, name in named[path]]}
        if path == "/api/documents/":
            found = documents if "до" in query["query"].lower() else []
            return 200, {"count": 120 if found else 0, "results": found}
        if path == "/api/documents/7/thumb/":
            return 200, b"RIFF\x10\0\0\0WEBPVP8 " + b"0" * 40, {"Content-Type": "image/webp"}
        if path == "/api/documents/post_document/":
            uploads.append(headers["raw"].decode("utf-8", "replace"))
            if "bad.txt" in uploads[-1]:
                return 400, {"document": ["File type text/x not supported"]}
            return 200, '"0f1e-task"'
        return 404, "x"
    return answer


def test_paperless_search(data):
    with extension("paperless-ngx", data, paperless([])) as (port, seen, down):
        for missing in ("paperlessURL", "apiToken"):
            _, view = port.open("index", preferences={**SERVER, missing: ""})
            assert "settings" in said(view) and "Open Settings" in names(view)
        settings = {**SERVER, "showDateInSubtitle": True, "dateFormat": "DD.MM.YYYY HH:MM"}
        session, view = port.open("index", preferences=settings)
        assert "Type a word" in said(view) and not seen
        view = port.search(session, "договор")
        first, second = items(view)
        assert first["title"] == "Договор 📄" and first["subtitle"] == "Банк - 04.03.2026"
        assert second["title"].startswith("Очень") and len(second["title"]) < 400
        assert sections(view) == ["First 2 of 120 documents"]
        panel = facts(view)
        assert (panel["Type"], panel["Correspondent"], panel["Tags"], panel["Created"]) == ("Contract", "Банк", "Важно", "04.03.2026")
        assert "data:image/webp;base64," in items(view, "List.Item.Detail")[0]["markdown"]
        press(port, session, view, "Open in Editor", first)
        press(port, session, view, "Open File in Browser", first)
        press(port, session, view, "Copy File URL", first)
        assert [p["target"] for p in sent(port, "shell.open")] == [
            "http://paper.example:8000/documents/7", "http://paper.example:8000/api/documents/7/preview/"]
        assert sent(port, "clipboard.write")[-1]["text"] == "http://paper.example:8000/api/documents/7/preview/"
        assert "paper-secret" not in json.dumps(view)
        assert "No Documents Found" in said(port.search(session, "zzz"))
        attempts = iter(range(9))
        failures_recover(port, session, down, lambda: port.search(session, f"до {next(attempts)}"), "Договор")
        down[:] = [(401, {"detail": "Invalid token."})]
        view = port.search(session, "до")
        assert "credentials" in said(view) and "Open Settings" in names(view)
        down[:] = [(302, "", {"Location": "https://other.example/"})]
        assert "another address" in said(port.search(session, "дом"))
        down.clear()
        session, view = port.open("index", preferences={**SERVER, "gridMode": True})
        view = port.search(session, "до")
        assert titles(view, "Grid.Item")[0] == "Договор 📄" and items(view, "Grid.Item")[1]["content"] == "📄"


def test_paperless_upload(data):
    uploads = []
    good, bad = data / "счёт.pdf", data / "bad.txt"
    good.write_bytes(b"%PDF-1.4 synthetic")
    bad.write_bytes(b"x")
    with extension("paperless-ngx", data, paperless(uploads)) as (port, _, down):
        down[:] = [(500, "x")]
        session, view = port.open("documentForm", preferences=SERVER)
        assert "HTTP 500" in said(view)
        down.clear()
        view = press(port, session, view, "Refresh")
        assert set(fields(view)) == {"filePaths", "title", "created", "correspondent", "type", "tags"}
        assert [n["title"] for n in items(view, "Form.TagPicker.Item")] == ["home", "Важно", "Важно (4)"]
        form = dict(filePaths=[str(good)], title="Счёт", created="2026-01-31", correspondent="1", type="-1", tags=["Важно (4)", "home"])
        for wrong, reason in (({"filePaths": []}, "Choose a file"), ({"created": "31.01.2026"}, "year-month-day"),
                              ({"filePaths": [str(data)]}, "not a folder"), ({"filePaths": [str(data / "none")]}, "could not be read")):
            port.act(session, action(view, "Upload Document"), **{**form, **wrong}, error=reason)
        assert not uploads
        port.act(session, action(view, "Upload Document"), **{**form, "filePaths": [str(bad)]}, error="File type text/x not supported")
        view = press(port, session, view, "Upload Document", **form)
        assert "Uploaded счёт.pdf" in toast(view) and len(uploads) == 2
        body = uploads[-1]
        assert "%PDF-1.4 synthetic" in body and 'name="created"\r\n\r\n2026-01-31' in body and 'name="correspondent"\r\n\r\n1' in body
        assert body.count('name="tags"') == 2 and "document_type" not in body and "Счёт" in body


# ---- Synonyms ----

ANSWER = json.dumps({"originalLanguage": "Italian", "synonyms": [
    {"emoji": "😊", "synonym": "joyful", "meaning": "full of joy"}, {"emoji": "x", "synonym": "merry", "meaning": None}]})


def models(calls):
    def answer(host, path, _query, headers):
        body = json.loads(headers["raw"])
        calls.append((host, path, headers, body))
        if path == "/v1/audio/speech":
            return 200, b"ID3" + b"0" * 50
        if host == "api.anthropic.com":
            if body["model"] == "refuses":
                return 200, {"stop_reason": "refusal", "content": []}
            return 200, {"stop_reason": "end_turn", "content": [{"type": "thinking", "thinking": ""}, {"type": "text", "text": ANSWER}]}
        if body.get("model") == "retired":
            return 404, {"error": {"message": "The model `retired` does not exist"}}
        return 200, {"choices": [{"message": {"content": "```json\n" + ANSWER + "\n```"}}]}
    return answer


def test_synonyms_with_openai(data):
    calls, answers = [], [{"response": 0}, {"response": 1}]
    settings = {"llmProvider": "openai", "openaiApiKey": "sk-synthetic"}
    with extension("synonyms", data, models(calls), {"host.dialog.confirm": lambda _p: answers.pop(0)}) as (port, _, down):
        session, view = port.open("find-synonyms", preferences=settings)
        assert "Type a word" in said(view) and len(menu(view)["children"]) == 20
        view = port.search(session, "gioioso")
        assert titles(view) == ['Find synonyms for "gioioso"'] and not calls
        view = press(port, session, view, "Find Synonyms")
        assert [(i["title"], i["subtitle"], i["icon"]) for i in items(view)] == [("joyful", "full of joy", "😊"), ("merry", "", "💬")]
        assert sections(view) == ["From Italian to English"]
        host, path, headers, body = calls[-1]
        assert (host, path, headers["authorization"]) == ("api.openai.com", "/v1/chat/completions", "Bearer sk-synthetic")
        assert (body["model"], body["reasoning_effort"], body["response_format"]) == ("gpt-6-luna", "low", {"type": "json_object"})
        press(port, session, view, "Copy to Clipboard", items(view)[0])
        assert sent(port, "clipboard.write")[-1]["text"] == "joyful"
        press(port, session, view, "Pronounce", items(view)[1])
        assert calls[-1][3]["input"] == "merry" and sent(port, "audio.play")[-1]["path"].endswith(".mp3")
        assert not list((data / "store").glob("*.mp3"))
        view = choose(port, session, view, "Russian")
        assert "Russian" in calls[-1][3]["messages"][0]["content"] and sections(view) == ["From Italian to Russian"]
        port.search(session, "")
        for reply, reason in (((500, "x"), "HTTP 500"), ((429, "x"), "rate limiting"), ((200, "<html>"), "JSON"), ((401, "x"), "credentials"),
                              ((200, {"choices": [{"message": {"content": "no"}}]}), "could not be read")):
            down[:] = [reply]
            view = press(port, session, port.search(session, "утро"), "Find Synonyms")
            assert reason in said(view) and "Open Settings" in names(view), (reply, said(view))
        down.clear()
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["joyful", "merry"]

        view = press(port, session, view, "View History", items(view)[0])
        assert [(i["title"], i["subtitle"]) for i in items(view)] == [("утро", "Russian"), ("gioioso", "Russian"), ("gioioso", "English")]
        assert titles(port.search(session, "утр")) == ["утро"]
        view = port.search(session, "")
        view = press(port, session, view, "Search Again", items(view)[2])
        assert sections(view) == ["From Italian to English"] and view["root"]["props"]["searchText"] == "gioioso"
        view = press(port, session, view, "View History")
        assert press(port, session, view, "Delete History")["mode"] == "unchanged"
        assert "Nothing Here" in said(press(port, session, view, "Delete History"))
        assert "sk-synthetic" not in json.dumps(view)
        # An older app without audio gets a message.
    with extension("synonyms", data, models(calls)) as (port, _, _):
        port.features = []
    calls.clear()


def test_synonyms_after_openai_ended_its_models(data):
    calls, usual, ended = [], models([]), [404, {"gpt-99"}]

    def routes(host, path, query, headers):
        body = json.loads(headers["raw"])
        calls.append((path, body))
        if path == "/v1/audio/speech" or body["model"] in ended[1]:
            return ended[0], {"error": {"code": "model_not_found", "message": "It does not exist"}}
        if body["model"] == "gpt-audio-1.5":
            return 200, {"choices": [{"message": {"content": None, "audio": {"data": base64.b64encode(b"ID3 synthetic").decode()}}}]}
        return usual(host, path, query, headers)

    settings = {"llmProvider": "openai", "openaiApiKey": "sk-synthetic"}
    with extension("synonyms", data, routes) as (port, _, _):
        session, _ = port.open("find-synonyms", preferences={**settings, "openaiModel": "gpt-4.1-mini"})
        view = press(port, session, port.search(session, "gioioso"), "Find Synonyms")
        assert titles(view) == ["joyful", "merry"] and calls[-1][1]["model"] == "gpt-6-luna"
        press(port, session, view, "Pronounce", items(view)[1])
        assert sent(port, "audio.play")[-1]["path"].endswith(".mp3")
        assert [path for path, _ in calls[-2:]] == ["/v1/audio/speech", "/v1/chat/completions"]
        body = calls[-1][1]
        assert body["audio"] == {"voice": "ash", "format": "mp3"} and body["messages"][-1]["content"] == "merry"
        # When that model has ended, too, the user learns why nothing is heard.
        ended[1].add("gpt-audio-1.5")
        for status in (404, 410, 400):
            ended[0] = status
            port.act(session, action(view, "Pronounce", items(view)[1]), error="OpenAI no longer has the models")
        assert len(sent(port, "audio.play")) == 1
        ended[0] = 404
        session, _ = port.open("find-synonyms", preferences={**settings, "openaiModel": "gpt-99"})
        view = press(port, session, port.search(session, "gioioso"), "Find Synonyms")
        assert 'no model "gpt-99". Change "OpenAI Model"' in said(view), said(view)


def test_synonyms_with_other_services(data):
    calls = []
    asked = []

    def ai(params):
        asked.append(params["prompt"])
        return ANSWER if len(asked) == 1 else RuntimeError("none")

    def ask(port, word="happy", **settings):
        session, _ = port.open("find-synonyms", preferences=settings)
        return press(port, session, port.search(session, word), "Find Synonyms")

    with extension("synonyms", data, models(calls), {"host.ai.ask": ai}) as (port, _, _):
        view = ask(port, 'say "hi"', llmProvider="raycast")
        assert titles(view) == ["joyful", "merry"] and '"say \\"hi\\""' in asked[0] and not calls
        assert "Pronounce" not in names(view)
        assert "Tezbar AI did not answer" in said(ask(port, llmProvider="raycast"))
        assert "Anthropic API key" in said(ask(port, llmProvider="anthropic"))
        assert titles(ask(port, llmProvider="anthropic", anthropicApiKey="ak")) == ["joyful", "merry"]
        host, path, headers, body = calls[-1]
        assert (host, path, headers["x-api-key"], headers["anthropic-version"]) == ("api.anthropic.com", "/v1/messages", "ak", "2023-06-01")
        assert body["model"] == "claude-haiku-5-5" and set(body) == {"model", "max_tokens", "messages"}
        assert "declined" in said(ask(port, llmProvider="anthropic", anthropicApiKey="ak", anthropicModel="refuses"))
        hosts = {"fireworks": ("api.fireworks.ai", "/inference/v1/chat/completions"), "groq": ("api.groq.com", "/openai/v1/chat/completions"),
                 "together": ("api.together.xyz", "/v1/chat/completions")}
        for provider, place in hosts.items():
            assert titles(ask(port, llmProvider=provider, **{f"{provider}ApiKey": "k"})) == ["joyful", "merry"]
            assert calls[-1][:2] == place
        view = ask(port, llmProvider="groq", groqApiKey="k", groqModel="retired")
        assert "still exists" in said(view) and "does not exist" in said(view)
        assert titles(ask(port, llmProvider="lmstudio")) == ["joyful", "merry"]
        assert calls[-1][0].startswith("localhost") and "model" not in calls[-1][3] and "authorization" not in calls[-1][2]
        own = dict(llmProvider="openai-compatible", openaiCompatibleModel="m")
        assert "address" in said(ask(port, **own))
        ask(port, **own, openaiCompatibleUrl="http://ai.example/v1/", openaiCompatibleKey="own")
        assert calls[-1][1] == "/v1/chat/completions" and calls[-1][2]["authorization"] == "Bearer own"


# ---- Obsidian Link Opener ----

def write(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


def make_vaults(data):
    work, home = data / "Работа", data / "home/Obsidian"
    for vault in (work, home):
        (vault / ".obsidian").mkdir(parents=True)
    settings = data / "home" / ("AppData/Roaming" if os.name == "nt" else "Library/Application Support")
    write(settings / "obsidian/obsidian.json", json.dumps({"vaults": {
        "1": {"path": str(work), "ts": 1767225600000}, "2": {"path": str(data / "gone"), "ts": 5}, "3": 7}}))
    write(work / ".obsidian/app.json", json.dumps({"userIgnoreFilters": ["archive/"]}))
    write(work / "Rust.md", "---\ntitle: Rust 🦀\naliases: [Ржавчина]\ngithub: https://github.com/rust-lang\nhomepage: https://rust-lang.org\n---\ntext")
    write(work / "sub/Анки.md", "---\nurl: https://anki.example/x\nmail: mailto:a@b.c\n---\n")
    write(work / "archive/old.md", "---\nurl: https://old.example\n---\n")
    write(work / ".trash/gone.md", "---\nurl: https://trash.example\n---\n")
    write(work / "plain.md", LONG)
    write(work / "broken.md", "---\nurl: [\n---\n")
    return work, home


def test_obsidian_links(data):
    work, _ = make_vaults(data)
    with extension("obsidian-link-opener", data) as (port, _, _):
        session, view = port.open("index")
        assert titles(view) == ["Работа", "Obsidian"] and view["title"] == "Select Vault"
        assert items(view)[1]["subtitle"] == "~/Obsidian"
        view = press(port, session, view, "Select This Vault", items(view)[0])
        assert "Now using Работа" in toast(view)
        assert titles(view) == ["Rust 🦀 • homepage", "↳ github", "Анки • url"]
        first, second, third = items(view)
        assert first["subtitle"] == "https://rust-lang.org/" and first["accessories"] == [{"text": "2 URLs"}]
        press(port, session, view, "Copy URL", second)
        assert sent(port, "clipboard.write")[-1]["text"] == "https://github.com/rust-lang"
        press(port, session, view, "Open github", first)
        for _ in range(4):
            press(port, session, view, "Open in Browser", third)
        assert [p["target"] for p in sent(port, "shell.open")] == ["https://github.com/rust-lang"] + ["https://anki.example/x"] * 4
        assert titles(port.search(session, "ржав")) == ["Rust 🦀 • homepage", "↳ github"]
        assert titles(port.search(session, "github")) == ["↳ github"]
        assert "No Results Found" in said(port.search(session, LONG))

        # Notes that are used more come first, unless that is switched off.
        assert titles(port.open("index")[1])[0] == "Анки • url"
        assert titles(port.open("index", preferences={"useFrecency": False})[1])[0] == "Rust 🦀 • homepage"

        # The index is kept for a while; Refresh sees new notes at once.
        write(work / "New.md", "---\nurl: https://new.example\n---\n")
        session, view = port.open("index")
        assert len(items(view)) == 3
        view = press(port, session, view, "Refresh", items(view)[0])
        assert "New • url" in titles(view)
        write(work / "New 2.md", "---\nurl: https://new.example/2\n---\n")
        assert len(items(port.open("index", preferences={"cacheTTL": "0"})[1])) == 5

        session, view = port.open("select-vault")
        assert items(view)[0]["accessories"][0]["text"] == "✓ Selected"
        assert titles(port.search(session, "obs")) == ["Obsidian"]
        view = press(port, session, port.search(session, "obs"), "Select This Vault")
        assert "No Links Found" in said(view)
        assert titles(press(port, session, view, "Select Different Vault")) == ["Работа", "Obsidian"]


def test_obsidian_index(data):
    work, home = make_vaults(data)
    with extension("obsidian-link-opener", data) as (port, _, _):
        session, view = port.open("refresh-index")
        view = press(port, session, view, "Select This Vault", items(view)[0])
        write(work / "New.md", "---\nurl: https://new.example\n---\n")
        session, view = port.open("refresh-index")
        found = facts(view)
        assert (found["Links"], found["Notes with links"], found["Folders with notes"]) == ("4", "3", "2")
        view = press(port, session, view, "Open Link Browser")
        assert "New • url" in titles(view)
        view = back(port, session, view)
        assert facts(view) == found
        (work / ".obsidian/app.json").unlink()
        assert facts(press(port, session, view, "Refresh Again"))["Links"] == "5"
        # A vault that was moved away is a message, not an empty list.
        work.rename(data / "moved")
        session, view = port.open("index", preferences={"cacheTTL": "0"})
        assert "could not be opened" in said(view) and "Select Different Vault" in names(view)
        (data / "moved").rename(work)
        assert len(items(press(port, session, view, "Refresh"))) == 5


# ---- Window Walker ----

def desktop(data, **more):
    window = {"path": "", "minimized": False, "screen": "one"}
    world = {"windows": [
        {**window, "id": 1, "title": "Почта — Входящие", "program": "chrome", "path": "aWNvbg=="},
        {**window, "id": 2, "title": "Docs", "program": "chrome", "minimized": True},
        {**window, "id": 3, "title": "заметки.txt", "program": "notepad", "screen": "two"},
        {**window, "id": 4, "title": "Tezbar", "program": "tezbar"}],
        "screens": [{"name": "one", "primary": True, "area": [0, 0, 1920, 1040]}, {"name": "two", "area": [1920, 0, 1000, 800]}], **more}
    (data / "world.json").write_text(json.dumps(world), encoding="utf-8")
    return world


def done(data):
    return json.loads((data / "world.json").read_text(encoding="utf-8")).get("log", [])


@windows_only
def test_windows_are_listed_and_switched(data):
    world = desktop(data)
    with extension("window-walker", data) as (port, _, _):
        session, view = port.open("list-windows")
        assert sections(view) == ["Google Chrome (2)", "Windows"]
        assert [(i["title"], i["subtitle"]) for i in items(view)] == [
            ("Google Chrome", "Почта — Входящие"), ("Google Chrome", "Docs"), ("Notepad", "заметки.txt")]
        assert items(view)[0]["icon"].startswith("data:image/png") and items(view)[1]["accessories"] == [{"text": "Minimized"}]
        assert port.refresh(session)["mode"] == "unchanged"
        world["windows"][2]["title"] = "новое.txt"
        (data / "world.json").write_text(json.dumps(world), encoding="utf-8")
        view = port.refresh(session)
        assert items(view)[2]["subtitle"] == "новое.txt"
        assert [i["subtitle"] for i in items(port.search(session, "почт"))] == ["Почта — Входящие"]
        assert "No Windows Found" in said(port.search(session, LONG))
        view = port.search(session, "")
        press(port, session, view, "Switch to Window", items(view)[1])
        assert done(data) == [{"do": "switch", "id": 2}] and sent(port, "window.visibility") == [{"visible": False}]
        # The number of a closed window can belong to another program later.
        world["windows"][0]["program"] = "other"
        (data / "world.json").write_text(json.dumps(world), encoding="utf-8")
        port.act(session, action(view, "Switch to Window", items(view)[0]), error="closed already")
        assert not done(data)
        desktop(data, refuse="Access denied")
        view = port.refresh(session)
        port.act(session, action(view, "Switch to Window", items(view)[0]), error="Access denied")
        assert sent(port, "window.visibility")[-1] == {"visible": True}
        desktop(data, fail="Windows is busy")
        view = port.refresh(session)
        assert "Windows is busy" in said(view) and port.refresh(session)["mode"] == "unchanged"
        desktop(data)
        assert len(items(press(port, session, view, "Refresh"))) == 3


@windows_only
def test_windows_are_arranged_and_closed(data):
    desktop(data)
    answers = [{"response": 0}, {"response": 1}]
    with extension("window-walker", data, extra={"host.dialog.confirm": lambda _p: answers.pop(0)}) as (port, _, _):
        session, view = port.open("list-windows")
        view = press(port, session, view, "Move to Layout…", items(view)[2])
        assert sections(view) == ["This Screen", "Other Screen, 1920 × 1040"] and len(items(view)) == 30
        assert port.refresh(session)["mode"] == "unchanged"
        view = port.search(session, "right half")
        view = press(port, session, view, "Move Window", items(view)[0])
        assert done(data) == [{"do": "place", "id": 3, "area": [2420, 0, 500, 800], "maximize": False}]
        assert view["title"] == "Switch Windows"

        press(port, session, view, "Focus Mode", items(view)[0])
        assert done(data)[1:] == [{"do": "minimize", "id": 3}, {"do": "switch", "id": 1}]
        view = port.refresh(session)
        view = press(port, session, view, "Minimize Window", items(view)[0])
        assert done(data)[-1] == {"do": "minimize", "id": 1} and len(done(data)) == 4

        assert press(port, session, view, "Close Window", items(view)[2])["mode"] == "unchanged"
        assert len(done(data)) == 4 and "Notepad" in sent(port, "dialog.confirm")[0]["title"]
        view = press(port, session, view, "Close Window", items(view)[2])
        assert done(data)[4:] == [{"do": "close", "id": 3}] and len(items(view)) == 2


@windows_only
def test_windows_are_pinned(data):
    world = desktop(data)
    with extension("window-walker", data) as (port, _, _):
        session, view = port.open("list-windows")
        view = press(port, session, view, "Pin Window", items(view)[1])
        assert sections(view) == ["Pinned", "Windows"] and items(view)[0]["subtitle"] == "Docs"
        view = press(port, session, view, "Unpin Window", items(view)[0])
        assert "Pinned" not in sections(view)
        view = press(port, session, view, "Permanently Pin", items(view)[2])
        assert items(view)[0]["title"] == "Notepad"
    world["windows"].pop(2)
    (data / "world.json").write_text(json.dumps(world), encoding="utf-8")
    with extension("window-walker", data) as (port, _, _):
        session, view = port.open("list-windows")
        assert items(view)[0]["accessories"][0]["text"] == "Closed" and "Switch to Window" not in names(view, items(view)[0])
        view = press(port, session, view, "Remove Permanent Pin", items(view)[0])
        assert "Pinned" not in sections(view) and not done(data)


if __name__ == "__main__":
    run({name: located(found) if name.startswith("test_") else found for name, found in globals().items()})
