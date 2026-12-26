"""Protocol tests for the productivity-09 lane. Run through tools/verify.py.

Every service is a local server with made-up answers, and every home folder is a temporary one.
"""
from contextlib import contextmanager
import json
from pathlib import Path
import sys
from urllib.parse import parse_qs

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import MAC, FakeTools, Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
ASK, OPEN, COPY, PASTE = "host.dialog.confirm", "host.shell.open", "host.clipboard.write", "host.clipboard.pasteText"
SELECTION, CLIPBOARD, HOME = "host.selection.read", "host.clipboard.read", "host.navigation.popToRoot"
YES, NO = {"response": 1, "status": "completed"}, {"response": 0, "status": "cancelled"}
WORKING = {OPEN: True, COPY: True, PASTE: True, HOME: {"status": "accepted"}, "host.shell.reveal": True,
           "host.shell.openWithApp": True, "host.settings.open": True}


class Screen(Port):
    """Remembers what each session shows: action ids are only good for the newest drawing."""

    def request(self, method, **params):
        reply = super().request(method, **params)
        if isinstance(reply, dict) and "root" in reply:
            self.shows = {**getattr(self, "shows", {}), params["sessionId"]: reply}
        return reply

    def do(self, session, title, row=None, /, error=None, **values):
        """Runs the action called `title`, of the row called `row` if there is one."""
        view = self.shows[session]
        offered = next(props for props in items(view) if props["title"] == row) if row else None
        return self.act(session, action(view, title, offered), error=error, **values)

    def back(self, session):
        return self.act(session, self.shows[session]["root"]["props"]["backActionId"])

    def called(self, method):
        return [params for name, params in self.calls if name == method]

    def texts(self, method):
        return [params["text"] for params in self.called(method)]


@contextmanager
def start(slug, data, origin=None, env=None, **effects):
    """`selection`, `clipboard`, `answer` and `ai` say what the app answers."""
    home = Path(data).resolve() / "home"
    home.mkdir(parents=True, exist_ok=True)
    names = {"selection": SELECTION, "clipboard": CLIPBOARD, "answer": ASK, "ai": "host.ai.ask", "apps": "host.apps.list"}
    given = {names[name]: value for name, value in effects.items()}
    with Screen(BINS, LANE, slug, data / "store", {**WORKING, **given}, origin, {"HOME": str(home), "USERPROFILE": str(home), **(env or {})}) as port:
        yield port


def said(reply):
    """The short message of a reply, with or without a view."""
    effects = reply.get("effects") or [{}]
    return effects[0].get("title") or reply.get("message", "")


def page(view):
    return view["root"]["props"]["markdown"].replace("\\", "")


def empty(view):
    props = items(view, "List.EmptyView")[0]
    return props["title"]


def fields(view):
    return {n["props"]["id"]: n["props"] for n in nodes(view["root"]) if n["type"].startswith("Form.") and "id" in n["props"]}


def offers(view):
    return [a["title"] for a in view["actions"]]


def facts(view):
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(view["root"]) if n["type"].endswith("Metadata.Label")}


def beside(view, title):
    row = next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == title)
    return row["children"][0]["props"]["markdown"].replace("\\", "")


# evaluate-math-expression

def test_expressions_are_worked_out(data):
    name, shown = "evaluate-math-expression", {"replaceSelection": False, "displayResult": True}
    with start(name, data, selection=" 2*(3+4)^2 ") as port:
        port.open(name)
        assert port.calls[-1] == (PASTE, {"text": "98"}) and not port.texts(COPY)
        port.effects[SELECTION] = "10/3"
        _, reply = port.open(name, preferences={"copyToClipboard": True, "displayResult": True, "maxDecimals": "2"})
        assert port.texts(PASTE)[-1] == port.texts(COPY)[-1] == "3.33" and said(reply) == "Result: 3.33"
        for text, result in [("0.1+0.2", "0.3"), ("sin(30)", "0.5"), ("5!", "120"), ("-2^2", None)]:
            port.effects[SELECTION] = text
            _, reply = port.open(name, preferences=shown)
            assert result is None or said(reply) == f"Result: {result}", (text, reply)


def test_bad_expressions_change_nothing(data):
    name = "evaluate-math-expression"
    with start(name, data, selection="") as port:
        port.open(name, error="Select a math expression")
        for text in ["привет 👋", "2+", "(" * 200_000 + "1", "9^9^9^9^9", "1/0", "process.exit()", "2;3"]:
            port.effects[SELECTION] = text
            message = port.request("session.open", sessionId="s", commandName=name, argumentValues={}, launchContext={},
                                   preferences={"replaceSelection": True, "maxDecimals": "3"}, error=" ")
            assert not isinstance(message, dict) or message.get("mode") != "view"
        port.effects[SELECTION] = "1+1"
        port.open(name, preferences={"replaceSelection": False}, error="at least one of the output options")
        assert not port.texts(PASTE) and not port.texts(COPY)
        port.effects[PASTE] = False
        port.open(name, error="could not paste")
        port.effects[PASTE] = True
        port.open(name)
        assert port.texts(PASTE)[-1] == "2"


# open-latest-url-from-clipboard

def test_only_web_addresses_are_opened(data):
    copied, selected = "open-latest-url-from-clipboard", "open-selected-url"
    with start(copied, data, clipboard=" https://example.com/ж?a=1 ", selection="http://example.org") as port:
        assert said(port.open(copied)[1]) == "Opened URL from clipboard"
        port.open(selected)
        targets = [params["target"] for params in port.called(OPEN)]
        assert targets == ["https://example.com/%D0%B6?a=1", "http://example.org/"], targets
        port.open(copied, preferences={"allowHttps": False}, error="do not allow")
        port.open(selected, preferences={"allowHttp": False}, error="do not allow")
        for text in ["", "привет", "file:///etc/passwd", "javascript:alert(1)", "mailto:a@example.org", "tel:1", "slack://open", "ftp://example.org", "https://a:b@example.org/"]:
            port.effects[CLIPBOARD] = port.effects[SELECTION] = text
            port.open(copied, error="not a web address")
            port.open(selected, error="Select a single web address")
        port.effects[SELECTION] = "https://example.org and more"
        port.open(selected, error="Select a single web address")
        assert len(port.called(OPEN)) == 2


# intention-clarifier

def test_intentions_become_a_sentence(data):
    with start("intention-clarifier", data) as port:
        prefs = {"customMoods": "calm, focus,, calm ,радость 🎉"}
        session, view = port.open("clarify-intention", preferences=prefs)
        picker = next(n for n in nodes(view["root"]) if n["type"] == "Form.TagPicker")
        assert [n["props"]["value"] for n in picker["children"]] == ["calm", "focus", "радость 🎉"] and offers(view) == ["Copy", "Paste"]
        port.do(session, "Copy", task=" ", error="Task Is Missing")
        assert not port.texts(COPY)
        reply = port.do(session, "Copy", task="write", mood=["calm", "радость 🎉"], reason="it helps")
        assert port.texts(COPY) == ["I want to write with a mindset of calm, радость 🎉 because it helps: "] and said(reply) == "Intention copied to clipboard"
        assert len(port.called(HOME)) == 1
        session, view = port.open("clarify-intention", preferences={**prefs, "defaultAction": "paste"})
        assert offers(view) == ["Paste", "Copy"]
        port.do(session, "Paste", task="write")
        assert port.texts(PASTE) == ["I want to write: "]


def test_moods_are_picked_and_the_category_is_kept(data):
    with start("intention-clarifier", data) as port:
        session, view = port.open("select-moods")
        assert len(items(view)) == 25 and "Copy the Selected Moods" not in offers(view)
        port.do(session, "Toggle Selection", "😌 calm")
        port.do(session, "Toggle Selection", "🎯 focus")
        port.do(session, "Toggle Selection", "🎨 inspired")
        port.do(session, "Toggle Selection", "🎯 focus")
        port.do(session, "Copy the Selected Moods", "😌 calm")
        assert port.texts(COPY) == ["😌 calm, 🎨 inspired"]
        menu = port.shows[session]["root"]["props"]["searchBarAccessory"]
        assert menu["type"] == "List.Dropdown"
        view = port.act(session, menu["props"]["actionId"], value="efficiency-and-execution")
        assert len(items(view)) == 9
    with start("intention-clarifier", data) as port:
        assert len(items(port.open("select-moods")[1])) == 9


# savvycal

def test_scheduling_links(data):
    links = {"l_1": "active", "l_2": "disabled"}
    trouble = []

    def site(method, host, path, query, headers, body):
        assert host == "api.savvycal.com" and headers["authorization"] == "Bearer pat_secret_1"
        if trouble:
            return trouble.pop(0)
        if method == "POST":
            key = path.split("/")[-2]
            links[key] = "disabled" if links[key] == "active" else "active"
            return 200, {"id": key, "state": links[key]}
        first = {"id": "l_1", "name": "Intro", "private_name": "Знакомство 👋", "slug": "intro", "scope": {"slug": "jo"}, "durations": [15, 30], "state": links["l_1"]}
        if query == "after=next":
            return 200, {"entries": [{"id": "l_2", "name": "Deep\u0007 Dive", "private_name": None, "slug": "deep dive", "scope": {"slug": "jo"}, "state": links["l_2"]}], "metadata": {"after": None}}
        return 200, {"entries": [first], "metadata": {"after": "next"}}

    with web(site) as (origin, seen), start("savvycal", data, origin, answer=NO) as port:
        name, prefs = "listSchedulingLinks", {"SavvycalToken": "pat_secret_1"}
        session, view = port.open(name)
        assert empty(view) == "No Access Token" and not seen
        port.do(session, "Open Settings")
        assert port.called("host.settings.open")
        trouble.append((500, "down"))
        session, view = port.open(name, preferences=prefs)
        assert empty(view) == "Service Trouble"
        view = port.do(session, "Refresh")
        assert titles(view) == ["Знакомство 👋", "Deep Dive"] and "pat_secret" not in json.dumps(view)
        assert [items(view)[0]["subtitle"], items(view)[1]["subtitle"]] == ["https://savvycal.com/jo/intro", "https://savvycal.com/jo/deep%20dive"]
        port.do(session, "Copy URL to Clipboard", "Deep Dive")
        port.do(session, "Paste URL in Place", "Знакомство 👋")
        port.do(session, "Open in Browser", "Знакомство 👋")
        assert port.texts(COPY) == ["https://savvycal.com/jo/deep%20dive"] and port.texts(PASTE) == [port.called(OPEN)[0]["target"]] == ["https://savvycal.com/jo/intro"]

        posts = lambda: [call for call in seen if call[0] == "POST"]  # noqa: E731
        port.do(session, "Turn Link Off", "Знакомство 👋")
        assert len(port.called(ASK)) == 1 and not posts() and links["l_1"] == "active"
        port.effects[ASK] = YES
        reply = port.do(session, "Turn Link Off", "Знакомство 👋")
        assert said(reply) == "Link is now disabled" and [call[2] for call in posts()] == ["/v1/links/l_1/toggle"]
        trouble.append((402, {"error": "plan"}))
        port.do(session, "Turn Link On", "Deep Dive", error="Request Refused")
        assert len(posts()) == 2 and links["l_2"] == "disabled"
        port.do(session, "Turn Link On", "Deep Dive")
        assert len(posts()) == 3 and links["l_2"] == "active"
        assert titles(port.search(session, "знаком")) == ["Знакомство 👋"] and empty(port.search(session, "нет")) == "No Matching Links"


# u301-url-shortener

def test_addresses_are_shortened(data):
    trouble = []

    def site(method, host, path, query, headers, body):
        asked = parse_qs(query)
        assert (method, host, path, asked["returnExisting"]) == ("GET", "api.u301.com", "/v3/shorten", ["1"])
        if trouble:
            return trouble.pop(0)
        if "bad" in asked["url"][0]:
            return 400, {"error": {"issues": [{"message": "This address is blocked"}]}}
        return 200, {"shortened": "https://u301.co/" + asked.get("slug", ["abc"])[0]}

    with web(site) as (origin, seen), start("u301-url-shortener", data, origin, clipboard="", selection="", ai="my-key") as port:
        clip, single, form = "shorten-url-from-clipboard", "shorten-selected-text", "index"
        session, view = port.open(clip)
        assert empty(view) == "No URL in the Clipboard" and not seen
        port.effects[CLIPBOARD] = "https://example.com/a\nтекст\nhttps://example.com/bad\nhttps://example.com/a\nhttp://localhost/x\n"
        view = port.do(session, "Refresh")
        assert titles(view) == ["https://u301.co/abc", "https://example.com/bad"] and items(view)[1]["subtitle"] == "This address is blocked"
        assert port.texts(COPY) == ["https://u301.co/abc\nhttps://example.com/bad"] and len(seen) == 2
        port.do(session, "Open URL", "https://u301.co/abc")
        assert port.called(OPEN)[0]["target"] == "https://u301.co/abc"

        port.open(single, error="Select one complete web address")
        port.effects[SELECTION] = " https://example.org/страница "
        trouble.append((503, "down"))
        port.open(single, error="Service Trouble")
        _, reply = port.open(single, preferences={"accessToken": "key_1", "workspaceId": "w1", "domainName": "go.example.org"})
        asked = parse_qs(seen[-1][3])
        assert said(reply) == "Copied shortened URL to clipboard" and seen[-1][4]["authorization"] == "Bearer key_1" and "key_1" not in seen[-1][3]
        assert (asked["url"], asked["domain"], asked["workspaceId"]) == (["https://example.org/страница"], ["go.example.org"], ["w1"])

        # A name of one's own goes before the one of the AI.
        ai = {"generateShortKeyByAI": True}
        session, view = port.open(form, arguments={"url": "https://example.com/a", "key": "mine", "comment": "заметка"}, preferences=ai)
        assert titles(view) == ["https://u301.co/mine"] and not port.called("host.ai.ask") and parse_qs(seen[-1][3])["comment"] == ["заметка"]
        assert "authorization" not in seen[-1][4]
        session, view = port.open(form, arguments={"url": "https://example.com/a"}, preferences=ai)
        assert titles(view) == ["https://u301.co/my-key"] and "https://example.com/a" in port.called("host.ai.ask")[0]["prompt"]
        port.effects["host.ai.ask"] = "Sure! Here is a key: ???"
        assert titles(port.open(form, arguments={"url": "https://example.com/a"}, preferences=ai)[1]) == ["https://u301.co/abc"]

        session, view = port.open(form, arguments={"url": "no address"})
        before = len(seen)
        assert fields(view)["url"]["defaultValue"] == "no address"
        port.do(session, "Shorten URL", url="no address", error="Invalid URL")
        assert len(seen) == before
        trouble.append((401, {"message": "Invalid API key"}))
        view = port.do(session, "Shorten URL", url="https://example.com/z", key="k", comment="")
        assert "Invalid API key" in page(view)
        view = port.do(session, "Refresh")
        assert titles(view) == ["https://u301.co/k"]
        assert set(fields(port.do(session, "Change Input"))) == {"url", "key", "comment"}


# smart-reply

def test_replies_are_written(data):
    trouble = []

    def site(method, host, path, query, headers, body):
        assert (method, host, path) == ("POST", "api.openai.com", "/v1/chat/completions") and headers["authorization"] == "Bearer sk-secret"
        if trouble:
            return trouble.pop(0)
        prompt = json.loads(body)["messages"][0]["content"]
        kind = "Ответ: спасибо" if "My notes" in prompt else "Перевод" if "спасибо" in prompt else "Hello, how are you?"
        return 200, {"choices": [{"message": {"content": kind}, "finish_reason": "stop"}]}

    message = "Здравствуйте, как ваши дела сегодня? Мы очень ждём вашего ответа."
    with web(site) as (origin, seen), start("smart-reply", data, origin, selection="") as port:
        name, prefs = "generate-reply", {"openAIApiKey": "sk-secret", "targetLanguage": "en"}
        session, view = port.open(name, preferences=prefs)
        assert "No Text Selected" in page(view) and not seen
        port.effects[SELECTION] = message
        session, view = port.open(name)
        assert "No OpenAI API Key" in page(view) and not seen
        trouble.append((429, {"error": {"code": "insufficient_quota", "message": "sk-secret"}}))
        session, view = port.open(name, preferences=prefs)
        assert "No Credit Left" in page(view) and "sk-secret" not in json.dumps(view)
        view = port.do(session, "Refresh")
        assert "Hello, how are you?" in page(view) and "Russian" in page(view) and message in json.loads(seen[-1][5])["messages"][0]["content"]
        port.do(session, "Copy Translation")
        assert port.texts(COPY) == ["Hello, how are you?"]
        view = port.do(session, "Generate Reply")
        assert set(fields(view)) >= {"reply", "tone", "style"}
        port.do(session, "Generate", error="Reply Text Is Missing", reply=" ")
        before = len(seen)
        view = port.do(session, "Generate", reply="say thanks", tone="casual", style="simple")
        prompt = json.loads(seen[before][5])["messages"][0]["content"]
        assert "in Russian" in prompt and "casual" in prompt and "say thanks" in prompt and len(seen) == before + 2
        assert "Ответ: спасибо" in page(view) and "Перевод" in page(view)
        port.do(session, "Copy to Clipboard")
        assert port.texts(COPY)[-1] == "Ответ: спасибо" and port.called(HOME)


# figlet

def small_font():
    """A font of one line, in which every letter is itself."""
    rows = ["flf2a$ 1 1 4 -1 0"]
    for code in [*range(32, 127), 196, 214, 220, 228, 246, 252, 223]:
        end = "#" if chr(code) == "@" else "@"
        rows.append(("$" if code == 32 else chr(code)) + end * 2)
    return "\n".join(rows) + "\n"


def test_banners(data):
    trouble = []

    def site(method, host, path, query, headers, body):
        assert (method, host) == ("GET", "raw.githubusercontent.com") and "/extensions/figlet/assets/fonts/" in path
        return trouble.pop(0) if trouble else (200, small_font())

    with web(site) as (origin, seen), start("figlet", data, origin, selection="") as port:
        port.open("copy-figlet", error="Type a text behind the command")
        port.open("copy-figlet", arguments={"text": "x" * 1001}, error="too long")
        port.open("copy-figlet", arguments={"text": "Hi", "font": "../../secret"}, error="Font Not Found")
        assert not seen
        trouble.append((500, "down"))
        port.open("copy-figlet", arguments={"text": "Hi"}, error="Font Not Loaded")
        trouble.append((200, "<html>"))
        port.open("copy-figlet", arguments={"text": "Hi"}, error="Font Not Usable")
        _, reply = port.open("copy-figlet", arguments={"text": "Hi you"})
        assert said(reply) == "FIGlet copied to clipboard" and port.texts(COPY)[0].strip() == "Hi you", port.texts(COPY)
        assert seen[-1][2].endswith("/Big.flf") and len(seen) == 3
        # The font is there now, so nothing is downloaded any more.
        port.effects[SELECTION] = "Selected"
        _, reply = port.open("paste-figlet")
        assert said(reply) == "FIGlet pasted to active application" and port.texts(PASTE)[0].strip() == "Selected" and len(seen) == 3
        port.open("paste-figlet", arguments={"text": "Hi", "font": "Star Wars"})
        assert seen[-1][2].endswith("/Star%20Wars.flf")
        port.open("copy-figlet", arguments={"text": "👋"}, error="no letters for this text")
        assert len(port.texts(COPY)) == 1


# excel-formula-beautifier

def test_formulas_from_the_clipboard(data):
    name = "excel-beautifier-clipboard"
    with start("excel-formula-beautifier", data, clipboard="") as port:
        session, view = port.open(name)
        assert "No Text in the Clipboard" in page(view)
        port.effects[CLIPBOARD] = "=IF(A1>0,SUM("
        assert "Not a Valid Formula" in page(port.do(session, "Refresh"))
        port.effects[CLIPBOARD] = '=IF(A1>0,SUM(B1:B9)*2,IF(C1="да; 👋",MAX(1,2),0))'
        view = port.do(session, "Refresh")
        tags = [n["props"]["text"] for n in nodes(view["root"]) if n["type"].endswith("TagList.Item")]
        assert "IF ×2" in tags and "SUM" in tags and '"да; 👋"' in page(view) and "\n" in page(view)
        port.do(session, "Copy Beautified Formula")
        copied = port.texts(COPY)[0]
        assert copied.startswith("=") and "\n" in copied and '"да; 👋"' in copied


def test_formulas_from_the_form(data):
    with start("excel-formula-beautifier", data) as port:
        session, view = port.open("excel-beautifier-form")
        field = next(iter(fields(view)))
        port.do(session, "Beautify", error="No Formula", **{field: " "})
        port.do(session, "Beautify", error="Not a Valid Formula", **{field: "SUM((1"})
        view = port.do(session, "Beautify", **{field: "IF(A1>0,SUM(B1:B9),0)"})
        result = next(props for name, props in fields(view).items() if name.startswith("beautified"))["defaultValue"]
        port.do(session, "Copy Beautified Formula")
        port.do(session, "Copy Original Formula", **{field: "IF(A1>0,SUM(B1:B9),0)"})
        assert port.texts(COPY) == [result, "=IF(A1>0,SUM(B1:B9),0)"] and "\n" in result
        view = port.do(session, "Clear")
        assert len(fields(view)) == 1 and field not in fields(view)


# markdown-slides

def test_slides_are_written_shown_and_exported(data):
    slides = data.resolve() / "home" / "slides"
    with start("markdown-slides", data, answer=NO) as port:
        session, view = port.open("preview-markdown-slides")
        assert "No Slides Here Yet" in page(view) and not slides.exists()
        port.do(session, "Create")
        assert (slides / "index.md").read_text(encoding="utf-8").startswith("# Untitled") and port.called(OPEN)[-1]["target"] == str(slides / "index.md")

        session, view = port.open("create-markdown-presentation")
        port.do(session, "Create File", title=" ", error="Title Is Missing")
        values = {"title": "Мой доклад", "content": "# Один\n\n---\n\n## Два 👋\n\n<script>alert(1)</script>", "theme": "gaia", "paginate": True}
        view = port.do(session, "Create File", **values)
        deck = slides / "мой_доклад.md"
        assert page(view) == "# Один" and deck.read_text(encoding="utf-8").startswith("---\nmarp: true\ntheme: gaia\npaginate: true\n---\n") and not port.called(ASK)
        reply = port.do(session, "Next")
        assert said(reply) == "Slide 2/2" and "Два 👋" in page(reply)
        port.do(session, "Open in Browser")
        made = (slides / "мой_доклад.html").read_text(encoding="utf-8")
        assert "<script" not in made.lower() and "&lt;script&gt;" in made and "Content-Security-Policy" in made and port.called(OPEN)[-1]["target"].endswith("мой_доклад.html")
        port.do(session, "Open in Browser")
        assert not port.called(ASK), "a page made here is replaced without a question"
        (slides / "мой_доклад.html").write_text("mine", encoding="utf-8")
        port.do(session, "Open in Browser")
        assert len(port.called(ASK)) == 1 and (slides / "мой_доклад.html").read_text(encoding="utf-8") == "mine"

        # The same title again: only with a yes.
        session, _ = port.open("create-markdown-presentation")
        port.do(session, "Create File", title="Мой доклад", content="# Neu", theme="default", paginate=False)
        assert "Один" in deck.read_text(encoding="utf-8")
        port.effects[ASK] = YES
        port.do(session, "Create File", title="Мой доклад", content="# Neu", theme="default", paginate=False)
        assert "Один" not in deck.read_text(encoding="utf-8")
        # The last one is remembered.
        assert page(port.open("preview-markdown-slides")[1]) == "# Neu"


def test_slides_are_listed_and_moved_to_the_trash(data):
    slides, trash = data.resolve() / "home" / "slides", data.resolve() / "home" / "Trash"
    tools = FakeTools(data, osascript=f"import os\nos.makedirs({str(trash)!r}, exist_ok=True)\nos.rename(sys.argv[-1], os.path.join({str(trash)!r}, os.path.basename(sys.argv[-1])))") if MAC else None
    program = str(data.resolve() / "Editor.app")
    apps = [{"name": "Редактор", "path": program}, {"name": "Store App", "path": "App_1!x"}]
    with start("markdown-slides", data, env=tools and tools.env, answer=NO, apps=apps) as port:
        name = "select-markdown-presentation"
        session, view = port.open(name)
        assert empty(view) == "Slides Folder Not Found"
        view = port.do(session, "Create Folder")
        assert slides.is_dir() and empty(view) == "No Presentations Yet"
        (slides / "a.md").write_text("---\nicon: star\n---\n# Alpha\n\n---\n\n# Next", encoding="utf-8")
        (slides / "b.md").write_bytes(b"\xff\xfe\x00")
        (slides / "c.txt").write_text("no", encoding="utf-8")
        view = port.do(session, "Refresh")
        assert titles(view) == ["Alpha", "b"] and facts(view)["Page Count"] == "2" and "cannot be read" in beside(view, "b")
        assert titles(port.search(session, "alp")) == ["Alpha"] and empty(port.search(session, "нет")) == "No Matching Presentations"
        port.search(session, "")
        port.do(session, "Show in Finder" if MAC else "Show in Explorer", "Alpha")
        assert port.called("host.shell.reveal")[-1]["path"] == str(slides / "a.md")
        view = port.do(session, "Open With...", "Alpha")
        assert titles(view) == ["Редактор"]
        port.do(session, "Open", "Редактор")
        assert port.called("host.shell.openWithApp") == [{"path": str(slides / "a.md"), "appPath": program}]

        session, view = port.open(name)
        bin_title = "Move to Trash" if MAC else "Move to Recycle Bin"
        port.do(session, bin_title, "Alpha")
        assert (slides / "a.md").exists() and len(port.called(ASK)) == 1
        port.effects[ASK] = YES
        view = port.do(session, bin_title, "Alpha")
        assert titles(view) == ["b"] and (trash / "a.md").exists() and not (slides / "a.md").exists()
        (slides / "b.md").unlink()
        port.do(session, bin_title, "b", error="File Not Moved")


def test_slides_are_generated(data):
    slides = data.resolve() / "home" / "slides"
    with start("markdown-slides", data, ai=RuntimeError("no model is set up")) as port:
        name = "generate-markdown-slides"
        session, view = port.open(name)
        assert set(fields(view)) == {"topic", "creativity"} and not port.called("host.ai.ask")
        port.do(session, "Generate", topic="", creativity="1", error="Topic Is Missing")
        session, view = port.open(name, arguments={"topic": "Чай", "creativity": "2"})
        assert "No Presentation Generated" in page(view) and "no model is set up" in page(view)
        port.effects["host.ai.ask"] = "```markdown\n# Чай\n\n![x](https://example.org/x.png)\n\n---\n\n# Конец\n```"
        view = port.do(session, "Refresh")
        asked = port.called("host.ai.ask")[-1]["prompt"]
        assert "Чай" in asked and "vivid" in asked and "# Чай" in page(view) and "![" not in page(view)
        view = port.do(session, "Create Presentation")
        assert (slides / "чай.md").read_text(encoding="utf-8").startswith("# Чай") and "Next" in offers(view)
        assert set(fields(port.do(port.open(name, arguments={"topic": "Чай"})[0], "Change Topic"))) == {"topic", "creativity"}


# nowledge-mem

def test_memories_are_found_and_saved(data):
    memories = [{"id": "m-1", "title": "Чай 🍵", "content": "Зелёный ![x](http://e.org/a.png)", "unit_type": "fact", "created_at": "2024-05-01T10:00:00Z", "time": "2 May", "is_favorite": True, "labels": ["home"]}]
    trouble = []

    def site(method, host, path, query, headers, body):
        assert host == "127.0.0.1" and headers["authorization"] == "Bearer nmem_1" and headers["x-nmem-api-key"] == "nmem_1"
        if trouble:
            return trouble.pop(0)
        if (method, path) == ("GET", "/memories"):
            assert parse_qs(query) == {"limit": ["15"], "space_id": ["Work"]}
            return 200, {"memories": memories}
        sent = json.loads(body)
        assert sent.pop("space_id") == "Work"
        if path == "/memories/search":
            hits = [{"memory": memories[0], "similarity_score": 0.91}, {"memory": {"id": "m-2", "content": "other"}, "similarity_score": 0.2}]
            return 200, hits if sent["query"] == "чай" else []
        assert path == "/memories"
        memories.append(sent)
        return 201, {"id": "m-3"}

    prefs = {"apiKey": "nmem_1", "space": "Work"}
    with web(site) as (origin, seen), start("nowledge-mem", data, origin, answer=NO) as port:
        trouble.append((500, {"detail": "broken nmem_1"}))
        session, view = port.open("search-memories", preferences=prefs)
        assert empty(view) == "Service Trouble" and "nmem_1" not in json.dumps(view)
        view = port.do(session, "Refresh")
        assert titles(view) == ["Чай 🍵"]
        view = port.search(session, "чай")
        assert titles(view) == ["Чай 🍵", "Untitled"] and "91%" in json.dumps(items(view)[0]["accessories"])
        port.do(session, "Copy All Above 50% (1)", "Чай 🍵")
        assert port.texts(COPY)[-1].startswith("## Чай 🍵 (91%)\n\nЗелёный")
        port.do(session, "Open in Nowledge Mem", "Чай 🍵")
        assert port.called(OPEN)[-1]["target"] == "nowledgemem://memory/m-1"
        view = port.do(session, "View Memory", "Чай 🍵")
        assert "Зелёный" in page(view) and "![" not in page(view) and facts(view)["Relevance"] == "91% — Excellent"
        port.do(session, "Copy Content")
        assert port.texts(COPY)[-1] == memories[0]["content"]
        port.back(session)
        assert empty(port.search(session, "нет")) == "No Memories Found"

        session, view = port.open("add-memory", preferences=prefs)
        port.do(session, "Save Memory", content=" ", error="Content Is Missing")
        values = {"content": "Новое 👋", "title": "T", "importance": "0.9"}
        port.do(session, "Save Memory", **values)
        assert len(port.called(ASK)) == 1 and len(memories) == 1
        port.effects[ASK] = YES
        trouble.append((503, "busy"))
        port.do(session, "Save Memory", error="Service Trouble", **values)
        assert len(memories) == 1
        reply = port.do(session, "Save Memory", **values)
        assert memories[1:] == [{"content": "Новое 👋", "title": "T", "importance": 0.9}] and said(reply) == "Memory saved"


def test_working_memory(data):
    trouble = [(404, {"detail": "none"})]

    def site(method, host, path, query, headers, body):
        assert (method, path) == ("GET", "/agent/working-memory") and headers.get("authorization") == (None if host == "mem.example.org" else "Bearer nmem_file")
        return trouble.pop(0) if trouble else (200, {"exists": True, "content": "# Сегодня\n\nдва слова", "date": "2026-01-02", "file_path": "/x/memory.md"})

    home = data.resolve() / "home"
    (home / ".nowledge-mem").mkdir(parents=True)
    (home / ".nowledge-mem" / "config.json").write_text(json.dumps({"apiKey": "nmem_file"}), encoding="utf-8")
    with web(site) as (origin, seen), start("nowledge-mem", data, origin) as port:
        session, view = port.open("working-memory")
        assert "Not Found" in page(view)
        view = port.do(session, "Refresh")
        assert "# Сегодня" in page(view) and facts(view)["Date"] == "2026-01-02"
        port.do(session, "Copy Working Memory")
        port.do(session, "Open in Nowledge Mem")
        assert port.texts(COPY) == ["# Сегодня\n\nдва слова"] and port.called(OPEN)[-1]["target"] == "nowledgemem://working-memory"
        # The key of the file belongs to the server on this computer.
        port.open("working-memory", preferences={"serverUrl": "https://mem.example.org"})
        assert seen[-1][1] == "mem.example.org"

        edit = "edit-working-memory"
        port.open(edit, error="No Working Memory Yet")
        port.open(edit, preferences={"space": "Work"}, error="Only for the Default Space")
        port.open(edit, preferences={"serverUrl": "https://mem.example.org"}, error="Only on This Computer")
        opened = len(port.called(OPEN))
        (home / "ai-now").mkdir()
        (home / "ai-now" / "memory.md").write_text("x", encoding="utf-8")
        port.open(edit)
        assert len(port.called(OPEN)) == opened + 1 and port.called(OPEN)[-1]["target"] == str(home / "ai-now" / "memory.md")


# ray-boop

def test_scripts_for_the_clipboard(data):
    with start("ray-boop", data, selection=" ", clipboard='{"b":1,"имя":"Жук 👋"}') as port:
        session, view = port.open("boop-scripts")
        sections = [n["props"]["title"] for n in nodes(view["root"]) if n["type"] == "List.Section"]
        assert sections == ["Suggested for the clipboard", "All Other Scripts"] and len(items(view)) == 100
        assert titles(view)[0] == "⭐ Format JSON" and '"имя": "Жук 👋"' in beside(view, "⭐ Format JSON") and "Suggested (90%)" in beside(view, "⭐ Format JSON")
        port.do(session, "Run Script on Text", "⭐ Format JSON")
        assert port.texts(COPY) == ['{\n  "b": 1,\n  "имя": "Жук 👋"\n}'] and not port.texts(PASTE)
        reply = port.do(session, "Transform and Paste", "Lowercase")
        assert port.texts(PASTE) == ['{"b":1,"имя":"жук 👋"}'] and said(reply) == "Result pasted" and port.called(HOME)

        session, view = port.open("boop-scripts")
        reply = port.do(session, "Run Script on Text", "Count Words")
        assert said(reply) == "2 words" and len(port.texts(COPY)) == 1, "a count is no new text"
        port.do(session, "Run Script on Text", "Hex to ASCII", error="Hex to ASCII")
        assert len(port.texts(COPY)) == 1 and "Not Possible" in beside(view, "Hex to ASCII")
        assert set(titles(port.search(session, "yaml"))) == {"⭐ JSON to YAML", "YAML to JSON"} and empty(port.search(session, "ъъъ")) == "No Such Script"


def test_scripts_for_the_selection(data):
    with start("ray-boop", data, selection="б\nа\n", clipboard="other") as port:
        name = "boop-scripts"
        session, view = port.open(name, preferences={"showPreview": False})
        assert offers(view)[0] == "Transform and Paste Back" and items(view)[0]["subtitle"] and "children" not in str(items(view)[0])
        assert not port.called(CLIPBOARD)
        port.do(session, "Transform and Paste Back", "Sort Lines")
        assert port.texts(PASTE) == ["а\nб"]
        session, view = port.open(name, preferences={"showPreview": False})
        port.do(session, "Copy to Clipboard", "Reverse Lines")
        assert port.texts(COPY) == ["\nа\nб"]

        port.effects[SELECTION] = "я" * 200_000
        session, view = port.open(name)
        assert empty(view) == "Too Much Text"
        port.effects[SELECTION], port.effects[CLIPBOARD] = "", ""
        view = port.do(session, "Refresh")
        assert "Nothing is selected" in beside(view, "Uppercase") and len(items(view)) == 100
        port.do(session, "Run Script on Text", "Lorem Ipsum")
        assert len(port.texts(COPY)[-1].split()) == 100
        # Long texts have no preview, but the scripts work.
        port.effects[CLIPBOARD] = "я" * 50_000
        view = port.do(session, "Refresh Suggestions", "Uppercase")
        assert "too long for a preview" in beside(view, "Uppercase")
        port.do(session, "Run Script on Text", "Uppercase")
        assert port.texts(COPY)[-1] == "Я" * 50_000


if __name__ == "__main__":
    run(globals())
