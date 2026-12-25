"""Protocol tests for the productivity-05 lane. Run through tools/remote.py.

Nothing real is touched. The home and Downloads folders are temporary, the voice is a stand-in, and
every request goes to a local server."""
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import sys
from threading import Event, Thread
import time
from urllib.parse import parse_qs, urlsplit

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
import harness  # noqa: E402
from harness import MAC, FakeTools, Port, action, items, nodes, run, titles  # noqa: E402

BINS = sys.argv[1]
KEY = "xai-TESTKEY0123456789"
YES = {"response": 1}
SSE = {"Content-Type": "text/event-stream"}
NAMES = {"open": "host.shell.open", "copy": "host.clipboard.write", "paste": "host.clipboard.pasteText", "select": "host.selection.read",
         "settings": "host.settings.open", "confirm": "host.dialog.confirm"}


# ---- Helpers

def web(routes):
    """The fixture server. `routes` gets the address without a scheme, the query, lower-case
    headers and JSON where the body is JSON."""
    def call(method, host, path, query, headers, body):
        try:
            body = json.loads(body)
        except ValueError:
            pass
        return routes(method, host + path, query, {k.lower(): v for k, v in headers.items()}, body)
    return harness.web(call)


def port_of(slug, data, origin=None, env=None, **effects):
    home = Path(data) / "home"
    home.mkdir(parents=True, exist_ok=True)
    clean = {"HOME": str(home), "USERPROFILE": str(home), "PATH": str(Path(data) / "no programs"),
             "TEZBAR_PORT_FIXTURE_TOOLS": str(Path(data) / "no tools"), "TEZBAR_PORT_FIXTURE_DOWNLOADS": str(Path(data) / "no downloads")}
    known = {NAMES[name]: effect for name, effect in effects.items()}
    return Port(BINS, LANE, slug, Path(data) / "data", known, origin or "http://127.0.0.1:9", clean | (env or {}))


def said(reply):
    return " ".join([reply.get("message") or "", *[e.get("title") or "" for e in reply.get("effects") or []]])


def dumps(value):
    return json.dumps(value, ensure_ascii=False)


def markdown(view):
    """The text of a page without the backslashes that keep it plain."""
    return view["root"]["props"]["markdown"].replace("\\", "")


def buttons(view, item=None):
    ids = (item or view["root"]["props"])["actionIds"]
    return [next(a["title"] for a in view["actions"] if a["id"] == i) for i in ids]


def row(view, title):
    return next(props for props in items(view) if props["title"] == title)


def aside(view, title):
    node = next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == title)
    return node["children"][0]["props"]["markdown"].replace("\\", "")


def labels(node):
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(node) if n["type"].endswith("Metadata.Label")}


def notes(item):
    return [a["text"] for a in item["accessories"]]


def empty(view):
    return items(view, "List.EmptyView")[0]["title"]


def do(port, session, view, label, title=None, error=None):
    """Runs the action `label`, of the row `title` if one is given."""
    return port.act(session, action(view, label, row(view, title) if title else None), error=error)


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def fields(view):
    """The form fields by their name without the number behind it."""
    found = [n["props"] for n in nodes(view["root"]) if n["type"].startswith("Form.") and n["props"].get("id")]
    return {(p["id"].rsplit("-", 1)[0] if p["id"][-1].isdigit() else p["id"]): p for p in found}


def submit(port, session, view, button, /, error=None, **changes):
    """Sends a form as the app does: the values it shows, with changes."""
    known = fields(view)
    assert set(changes) <= set(known), (set(changes), set(known))
    values = {name: changes.get(name, p.get("defaultValue", "")) for name, p in known.items()}
    return port.act(session, action(view, button), error=error, **{known[name]["id"]: value for name, value in values.items()})


def choose(port, session, view, value):
    return port.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value=value)


def choices(view):
    return [n["props"]["value"] for n in view["root"]["props"]["searchBarAccessory"]["children"]]


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def calls(port, name):
    return [params for method, params in port.calls if method == NAMES[name]]


def until(port, session, check, seconds=30):
    """Redraws like the app does after `invalidate`, until the view satisfies `check`."""
    end = time.monotonic() + seconds
    while True:
        view = port.refresh(session)
        if view.get("mode") == "view" and check(view):
            return view
        assert time.monotonic() < end, f"Never reached: {dumps(view)[:1500]}"
        time.sleep(0.05)


def ready(view):
    return not view["root"]["props"].get("isLoading")


def eventually(check, seconds=20):
    end = time.monotonic() + seconds
    while not check():
        assert time.monotonic() < end, "it never happened"
        time.sleep(0.05)


def stored(port):
    return b"".join(path.read_bytes() for path in port.data.rglob("*") if path.is_file())


# ---- Text Format Improver

def test_text_format_corrects_the_selection(data):
    selected = {"text": "使用raycast来 整理,文字!\n第2行"}
    with port_of("text-format-improver", data, select=lambda _: selected["text"], paste=True) as port:
        assert "corrected" in said(port.open("text-format")[1])
        assert calls(port, "paste") == [{"text": "使用 raycast 来 整理，文字！\n第 2 行"}]
        for same in ["plain english,text", "使用 raycast 来"]:
            selected["text"] = same
            assert "nothing to correct" in said(port.open("text-format")[1])
        selected["text"] = ""
        port.open("text-format", error="Select some text first")
        selected["text"] = "中" * 100_000
        port.open("text-format", error="at most 200 KB")
        assert len(calls(port, "paste")) == 1
    refused = {"select": RuntimeError("no selection"), "paste": True}
    with port_of("text-format-improver", data, **refused) as port:
        port.open("text-format", error="Select some text first")


# ---- Zsh Aliases

def test_zsh_aliases_are_changed_in_place(data):
    home = Path(data) / "home"
    home.mkdir()
    rc, other = home / ".zshrc", home / ".zsh_aliases"
    text = "# мой файл\r\nexport A=1\r\nalias ll='ls -la' # список\r\n  alias -g G=\"| grep\"\r\nalias a=1 b=2\r\n"
    rc.write_bytes(text.encode())
    other.write_bytes("alias gs='git status'".encode())
    answer = {"response": 0}
    with port_of("zsh-aliases", data, copy=True, paste=True, confirm=lambda _: answer) as port:
        session, view = port.open("manage-aliases")
        assert titles(view) == ["a", "G", "gs", "ll"]
        assert notes(row(view, "a")) == ["read-only", ".zshrc"] and "Edit Alias" not in buttons(view, row(view, "a"))
        assert notes(row(view, "G")) == ["global", ".zshrc"] and row(view, "ll")["subtitle"] == "ls -la"
        do(port, session, view, "Copy Alias Command", "gs")
        do(port, session, view, "Copy Alias Name", "gs")
        do(port, session, view, "Paste Alias Command", "gs")
        assert [call["text"] for call in calls(port, "copy")] == ["git status", "gs"] and calls(port, "paste") == [{"text": "git status"}]
        assert titles(port.search(session, "GIT")) == ["gs"] and empty(port.search(session, "zzz")) == "No Matching Aliases"
        view = port.search(session, "")

        form = do(port, session, view, "Edit Alias", "ll")
        assert (fields(form)["name"]["defaultValue"], fields(form)["command"]["defaultValue"]) == ("ll", "ls -la")
        for reason, change in [("Enter a name", {"name": " "}), ("letters, digits", {"name": "a b"}), ("already in ~/.zsh_aliases", {"name": "gs"}),
                               ("Enter a command", {"command": ""}), ("single line", {"command": "a\nb"})]:
            submit(port, session, form, "Update Alias", error=reason, **change)
        assert rc.read_bytes() == text.encode()
        view = submit(port, session, form, "Update Alias", name="l", command="echo it's 👋")
        assert "updated" in said(view) and row(view, "l")["subtitle"] == "echo it's 👋"
        text = text.replace("alias ll='ls -la' #", "alias l='echo it'\\''s 👋' #")
        assert rc.read_bytes() == text.encode()

        form = do(port, session, view, "Add New Alias", "l")
        assert [option["props"]["value"] for n in nodes(form["root"]) if n["type"] == "Form.Dropdown" for option in n["children"]] == [".zshrc", ".zsh_aliases"]
        submit(port, session, form, "Add Alias", error="already in ~/.zshrc", name="G", command="x")
        view = submit(port, session, form, "Add Alias", name="..", command="cd ..", file=".zsh_aliases")
        assert other.read_bytes() == b"alias gs='git status'\nalias ..='cd ..'\n" and ".." in titles(view)

        assert do(port, session, view, "Remove Alias", "G")["mode"] == "unchanged" and rc.read_bytes() == text.encode()
        answer.update(YES)
        view = do(port, session, view, "Remove Alias", "G")
        text = text.replace('  alias -g G="| grep"\r\n', "")
        assert rc.read_bytes() == text.encode() and "G" not in titles(view)

        # Another program changed the file meanwhile: a moved line is found, a changed one is not touched.
        moved = "# new\n" + text
        rc.write_bytes(moved.encode())
        view = do(port, session, view, "Remove Alias", "l")
        assert rc.read_bytes() == moved.replace("alias l='echo it'\\''s 👋' # список\r\n", "").encode()
        other.write_bytes(b"alias gs='git switch'\n")
        do(port, session, view, "Remove Alias", "gs", error="no longer in ~/.zsh_aliases")
        view = do(port, session, view, "Refresh", "gs")
        assert row(view, "gs")["subtitle"] == "git switch" and sorted(path.name for path in home.iterdir()) == [".zsh_aliases", ".zshrc"]

        rc.write_bytes(b"alias z=1\n\xff\xfe\n")
        view = do(port, session, view, "Refresh", "gs")
        do(port, session, view, "Remove Alias", "z", error="not UTF-8")
        assert rc.read_bytes() == b"alias z=1\n\xff\xfe\n"


def test_zsh_aliases_start_without_files(data):
    home = Path(data) / "home"
    with port_of("zsh-aliases", data) as port:
        session, view = port.open("manage-aliases")
        assert empty(view) == "No Aliases Found"
        form = do(port, session, view, "Add New Alias")
        view = submit(port, session, form, "Add Alias", name="ll", command="ls")
        assert titles(view) == ["ll"] and (home / ".zshrc").read_bytes() == b"alias ll='ls'\n"
    if MAC:
        # The file is often a link into a folder with settings.
        real = Path(data) / "dotfiles"
        real.mkdir()
        (home / ".zshrc").rename(real / "zshrc")
        (real / "zshrc").chmod(0o600)
        (home / ".zshrc").symlink_to(real / "zshrc")
        with port_of("zsh-aliases", data) as port:
            session, view = port.open("manage-aliases")
            form = do(port, session, view, "Edit Alias", "ll")
            submit(port, session, form, "Update Alias", command="ls -l")
        assert (home / ".zshrc").is_symlink() and (real / "zshrc").read_bytes() == b"alias ll='ls -l'\n"
        assert (real / "zshrc").stat().st_mode & 0o777 == 0o600


# ---- Lodash

def lodash_document(count=120):
    entry = '<h3 id="_{0}"><code>_.{0}(value)</code></h3>\n[&#x24C8;](https://x) [&#x24C9;][1]\n\nDoes *{0}*.\n\n{1}#### Example\n```js\n_.{0}([1]);\n```\n---\n'
    head = entry.format("head", "#### Aliases\n*_.first*\n\n")
    return "## `“Array” Methods`\n" + head + "".join(entry.format(f"fn{n}", "") for n in range(count)) + "## `Properties`\n" + entry.format("templateSettings.escape", "")


def test_lodash_shows_its_documentation(data):
    answers = [(500, ""), (200, "moved"), (200, lodash_document())]

    def routes(method, url, query, headers, body):
        assert (method, url) == ("GET", "raw.githubusercontent.com/lodash/lodash/4.18.1/doc/README.md")
        return answers.pop(0)
    with web(routes) as (origin, seen), port_of("lodash", data, origin, open=True, copy=True) as port:
        session, view = port.open("index")
        assert empty(view) == "The Documentation Could Not Be Loaded" and "HTTP 500" in dumps(view)
        do(port, session, view, "Open Lodash Website")
        assert "could not be read" in dumps(do(port, session, view, "Try Again"))
        view = do(port, session, view, "Try Again")
        assert len(titles(view)) == 122 and [n["props"]["title"] for n in nodes(view["root"]) if n["type"] == "List.Section"] == ["Array", "Properties"]
        assert notes(row(view, "head")) == ["also first"] and "_.head(value)" in aside(view, "head") and "Does *head*" in aside(view, "head")
        assert "Copy Import" not in buttons(view, row(view, "templateSettings.escape"))
        for label in ["Open in Browser", "Copy Name", "Copy URL", "Copy Import"]:
            do(port, session, view, label, "head")
        assert calls(port, "open")[-1]["target"] == "https://lodash.com/docs/#head"
        assert [call["text"] for call in calls(port, "copy")] == ["head", "https://lodash.com/docs/#head", 'import { head } from "lodash"']
        assert titles(port.search(session, "FIRST")) == ["head"] and titles(port.search(session, "fn11"))[0] == "fn11"
        assert empty(port.search(session, "zzz")) == "No Matching Functions"
        view = port.search(session, "")
        answers.append((404, ""))
        do(port, session, view, "Reload Documentation", "head", error="could not find")
        answers.append((200, lodash_document(150)))
        view = do(port, session, view, "Reload Documentation", "head")
        assert len(titles(view)) == 152 and "reloaded" in said(view) and len(seen) == 5
    # Without a network the kept copy is shown.
    with port_of("lodash", data) as port:
        assert len(titles(port.open("index")[1])) == 152


# ---- Prompts.chat

def prompt(id, title, content, kind="TEXT", votes=0, author="ann", category=None, tags=(), **more_):
    category = category and {"id": "c", "name": category, "slug": category.lower()}
    return {"id": id, "title": title, "slug": f"slug-{id}", "description": f"About {title}", "content": content, "type": kind, "voteCount": votes,
            "author": {"username": author, "name": None}, "category": category, "tags": [{"id": "t", "name": tag, "slug": tag} for tag in tags], **more_}


PROMPTS = [prompt("p1", "Переводчик", "Переведи на ${language:English}: ${text}", votes=5, category="Work", tags=["язык"]),
           prompt("p2", "Cat *photo*", "A cat", kind="IMAGE", votes=9, author="bob", category="Art"),
           prompt("p3", "Plan & go?", "Plan my day & go 👋", votes=1, author="Cid", category="Work")]


def test_prompts_are_downloaded_and_cleared(data):
    answer, answers, gate = {"response": 0}, [], Event()

    def routes(method, url, query, headers, body):
        assert (method, url, query) == ("GET", "prompts.chat/prompts.json", "full_content=true")
        if len(seen) == 1:
            gate.wait(30)
            return 200, {"prompts": PROMPTS}
        return answers.pop(0)
    with web(routes) as (origin, seen), port_of("prompts-chat", data, origin, confirm=lambda _: answer, open=True, settings=True) as port:
        session, view = port.open("download-prompts")
        assert labels(view["root"]) == {"Prompts": "0", "Last Download": "Never", "Source": "https://prompts.chat"} and not seen
        # Cancelled, refused, wrong, and then complete.
        view = do(port, session, view, "Download All Prompts")
        assert "being loaded" in markdown(view) and not ready(view)
        eventually(lambda: seen)
        view = do(port, session, view, "Cancel")
        assert ready(view) and buttons(view)[0] == "Download All Prompts" and labels(view["root"])["Prompts"] == "0"
        gate.set()
        answers.append((429, ""))
        for reason, following in [("rate limiting", (200, {"prompts": []})), ("no list of prompts", (200, "<html>")), ("invalid JSON", (200, {"count": 3, "prompts": [*PROMPTS, {"id": 5}]}))]:
            do(port, session, view, "Download All Prompts")
            view = until(port, session, ready)
            assert reason in markdown(view), view
            answers.append(following)
        do(port, session, view, "Download All Prompts")
        view = until(port, session, ready)
        assert labels(view["root"])["Prompts"] == "3" and "Download Again" in buttons(view)
        do(port, session, view, "Open Website")
        assert [call["target"].rstrip("/") for call in calls(port, "open")] == ["https://prompts.chat"]
        assert do(port, session, view, "Clear Cache")["mode"] == "unchanged" and len(calls(port, "confirm")) == 1
        answer.update(YES)
        view = do(port, session, view, "Clear Cache")
        assert labels(view["root"])["Prompts"] == "0" and "Переводчик".encode() not in stored(port)
        session, view = port.open("search-prompts", preferences={"baseUrl": "not an address"})
        assert buttons(view)[0] == "Open Settings"
        do(port, session, view, "Open Settings")


def test_prompts_are_found_and_run(data):
    many = [prompt(f"m{n}", f"Item {n}", "text " * 5, author="zoe") for n in range(150)]
    broken = [True]

    def routes(method, url, query, headers, body):
        assert url == "prompts.chat/prompts.json"
        return (503, "") if broken.pop() else (200, {"prompts": PROMPTS + many})
    with web(routes) as (origin, seen), port_of("prompts-chat", data, origin, open=True, copy=True) as port:
        session, view = port.open("search-prompts")
        assert empty(view) == "No Prompts Yet"
        do(port, session, view, "Download All Prompts")
        view = until(port, session, ready)
        assert empty(view) == "The Prompts Could Not Be Loaded" and "HTTP 503" in dumps(view)
        broken.append(False)
        do(port, session, view, "Try Again")
        view = until(port, session, lambda view: empty(view) == "Type to Search")
        assert "153 prompts" in dumps(view) and empty(port.search(session, "я")) == "Type to Search"
        assert empty(port.search(session, "zzz")) == "No Matching Prompts"
        assert titles(port.search(session, "ЯЗЫК")) == ["Переводчик"], "found by its tag"
        view = port.search(session, "item")
        assert len(titles(view)) == 100 and view["root"]["props"]["__hasMore"]
        view = more(port, session)
        assert len(titles(view)) == 150 and not view["root"]["props"]["__hasMore"]

        view = port.search(session, "переведи")
        page = do(port, session, view, "View Details", "Переводчик")
        assert "${language:English}" in markdown(page) and labels(page["root"])["Votes"] == "5"
        do(port, session, page, "Copy URL")
        do(port, session, page, "Copy Prompt")
        do(port, session, page, "Open in Browser")
        assert [call["text"] for call in calls(port, "copy")] == ["https://prompts.chat/ann/slug-p1", PROMPTS[0]["content"]]
        assert calls(port, "open") == [{"target": "https://prompts.chat/ann/slug-p1"}]
        form = do(port, session, page, "Run Prompt")
        ids = [props["id"] for props in items(form, "Form.TextField")]
        assert [props["title"] for props in items(form, "Form.TextField")] == ["language", "text"]
        port.act(session, action(form, "Copy Filled Prompt"), **{ids[0]: "", ids[1]: "кот & пёс"})
        assert calls(port, "copy")[-1]["text"] == "Переведи на English: кот & пёс"
        view = port.act(session, action(form, "Run Prompt"), **{ids[0]: "Deutsch", ids[1]: "кот"})
        assert "ChatGPT" in titles(view) and "Mitte.ai" not in titles(view)
        view = port.search(session, "claude")
        assert "Opened in Claude" in said(do(port, session, view, "Run with Claude"))
        target = urlsplit(calls(port, "open")[-1]["target"])
        assert (target.netloc, parse_qs(target.query)) == ("claude.ai", {"q": ["Переведи на Deutsch: кот"]})
        view = port.search(session, "gemini")
        assert "copied" in said(do(port, session, view, "Run with Gemini"))
        assert calls(port, "copy")[-1]["text"] == "Переведи на Deutsch: кот" and calls(port, "open")[-1]["target"] == "https://gemini.google.com/app"
        assert back(port, session, back(port, session, view))["root"]["type"] == "Detail"

        session, view = port.open("browse-prompts")
        assert titles(view)[:3] == ["Cat *photo*", "Переводчик", "Plan & go?"] and "sort:upvotes" in choices(view)
        assert titles(choose(port, session, view, "sort:recent"))[0] == "Переводчик"
        assert titles(choose(port, session, view, "sort:author"))[:3] == ["Переводчик", "Cat *photo*", "Plan & go?"]
        view = choose(port, session, view, "type:IMAGE")
        assert titles(view) == ["Cat *photo*"]
        services = do(port, session, view, "Run Prompt", "Cat *photo*")
        assert "Mitte.ai" in titles(services)

        session, view = port.open("browse-categories")
        assert titles(view) == ["Work", "Art"] and row(view, "Work")["subtitle"] == "2 prompts"
        view = do(port, session, view, "View Prompts", "Work")
        assert titles(view) == ["Переводчик", "Plan & go?"] and titles(port.search(session, "plan")) == ["Plan & go?"]
        assert titles(back(port, session, view)) == ["Work", "Art"]

        session, view = port.open("random-prompt")
        first = view["title"]
        assert first == port.refresh(session)["title"] and do(port, session, view, "Another Prompt")["title"] != first
        assert len(seen) == 2

        # A refresh that fails is told once, and the list stays.
        session, view = port.open("browse-prompts")
        broken.append(True)
        do(port, session, view, "Refresh Prompts", "Plan & go?")
        view = until(port, session, lambda view: "could not be loaded" in said(view))
        assert "HTTP 503" in said(view) and len(titles(view)) == 100 and "could not" not in said(port.refresh(session))


def test_prompts_of_the_real_size(data):
    """The site sends about 22 MB, and the app takes views of up to 2 MB (see harness.check_view)."""
    many = [prompt(f"n{n}", f"Подсказка {n}", "длинный текст 👋 " * 200, category=f"C{n % 50}", tags=["a", "b"]) for n in range(4000)]
    many[7]["content"] = "x" * 150_000
    with web(lambda *_: (200, dumps({"prompts": many}))) as (origin, _), port_of("prompts-chat", data, origin, copy=True) as port:
        session, view = port.open("search-prompts")
        do(port, session, view, "Download All Prompts")
        until(port, session, lambda view: empty(view) == "Type to Search", 60)
        view = port.search(session, "подсказка")
        for _ in range(6):
            view = more(port, session)
        assert len(titles(view)) == 500 and not view["root"]["props"]["__hasMore"]
        page = do(port, session, port.search(session, "подсказка 7"), "View Details", "Подсказка 7")
        assert "The end is not shown" in markdown(page)
        do(port, session, page, "Copy Prompt")
        assert len(calls(port, "copy")[0]["text"]) == 150_000
    with port_of("prompts-chat", data) as port:
        assert len(titles(port.open("browse-categories")[1])) == 50


def test_prompts_from_an_own_site(data):
    texts = [(500, ""), (200, {"content": "The whole text"}), (404, {"error": "not_found"})]

    def routes(method, url, query, headers, body):
        if url == "notes.home/x/prompts.json":
            cut = {**prompt("a b", "Long", ""), "content": None, "contentPreview": "The wh..."}
            return 200, {"prompts": [cut, {**cut, "id": "s", "title": "Short", "contentPreview": "Short"}]}
        assert url == "notes.home/x/api/prompts/a%20b"
        return texts.pop(0)
    own = {"baseUrl": "http://notes.home/x/"}
    with web(routes) as (origin, _), port_of("prompts-chat", data, origin, copy=True) as port:
        session, view = port.open("browse-prompts", preferences=own)
        do(port, session, view, "Download All Prompts")
        view = until(port, session, lambda view: titles(view) == ["Long", "Short"])
        do(port, session, view, "Copy Prompt", "Short")
        do(port, session, view, "Copy Prompt", "Long", error="HTTP 500")
        do(port, session, view, "Copy Prompt", "Long")
        do(port, session, view, "Copy Prompt", "Long", error="removed from the site")
        do(port, session, view, "Copy URL", "Long")
        assert [call["text"] for call in calls(port, "copy")] == ["Short", "The whole text", "http://notes.home/x/ann/slug-a%20b"]
        assert empty(port.open("browse-prompts")[1]) == "No Prompts Yet", "another site has its own prompts"


# ---- Grok

def sse(*pieces, end="stop"):
    events = [{"choices": [{"delta": {"content": piece}, "finish_reason": None}]} for piece in pieces]
    if end:
        events.append({"choices": [{"delta": {"content": ""}, "finish_reason": end}]})
    return 200, "".join(f"data: {json.dumps(event)}\n\n" for event in events) + ("data: [DONE]\n\n" if end else ""), SSE


SERVICE = {"models": [{"id": "grok-4.7", "output_modalities": ["text"]}, {"id": "grok-draw", "output_modalities": ["image"]}, {"id": "grok-9-new"}]}


def grok(answers, sent, models=lambda: (200, SERVICE), gate=None):
    """The part of the xAI API that is used."""
    def routes(method, url, query, headers, body):
        assert headers["authorization"] == f"Bearer {KEY}"
        if (method, url) == ("GET", "api.x.ai/v1/language-models"):
            return models()
        assert (method, url) == ("POST", "api.x.ai/v1/chat/completions")
        sent.append(body)
        if gate:
            gate.wait(30)
        return answers.pop(0)
    return web(routes)


def finished(title):
    return lambda view: ready(view) and title in titles(view)


def test_grok_answers_and_recovers(data):
    answers, sent = [], []
    with grok(answers, sent) as (origin, _), port_of("grok-ai", data, origin, copy=True, settings=True) as port:
        session, view = port.open("ask")
        assert buttons(view)[0] == "Open Settings" and "console.x.ai" in markdown(view)
        do(port, session, view, "Open Settings")
        session, view = port.open("ask", preferences={"apiKey": KEY})
        assert "grok-4.3" in aside(view, "Ask Grok")
        view = until(port, session, lambda view: "grok-9-new" in choices(view))
        assert "grok-draw" not in choices(view) and choices(view)[0] == "default"
        choose(port, session, view, "grok-9-new")
        view = port.search(session, "Привет *мир* 👋")
        answers.append(sse("**Да", "**\n![x](https://spy.example/a.png)"))
        view = do(port, session, view, "Get Answer")
        assert view["root"]["props"]["searchText"] == ""
        view = until(port, session, finished("Привет *мир* 👋"))
        shown = aside(view, "Привет *мир* 👋")
        assert shown.startswith("**Да**") and "![x](" not in view["root"]["children"][0]["children"][0]["props"]["markdown"]
        assert sent[-1] == {"model": "grok-9-new", "stream": True, "messages": [{"role": "system", "content": "You are a helpful assistant."}, {"role": "user", "content": "Привет *мир* 👋"}]}
        do(port, session, view, "Copy Answer", "Привет *мир* 👋")
        do(port, session, view, "Copy Question", "Привет *мир* 👋")
        assert [call["text"][:6] for call in calls(port, "copy")] == ["**Да**", "Привет"]

        # Failures keep the question, and the next try works.
        view = port.search(session, "Ещё?")
        for reply, reason in [((400, {"code": "x", "error": f"Incorrect API key provided: {KEY}"}), "did not accept"), ((403, {}), "no credit"), ((429, {}), "a limit"),
                              ((500, "x"), "error 500"), ((404, {"error": "The model grok-9-new does not exist"}), "command Models"), ((200, "no json"), "empty answer"),
                              (sse("half", end=None), "dropped")]:
            answers.append(reply)
            do(port, session, view, "Try Again" if "Failed" in dumps(view) else "Get Answer")
            view = until(port, session, finished("Ещё?"))
            assert reason in aside(view, "Ещё?") and KEY not in dumps(view), view
        assert "half" in aside(view, "Ещё?")
        view = do(port, session, view, "Edit Question", "Ещё?")
        assert view["root"]["props"]["searchText"] == "Ещё?" and titles(view) == ["Привет *мир* 👋"]
        answers.append(sse("Конечно"))
        do(port, session, view, "Get Answer")
        view = until(port, session, finished("Ещё?"))
        assert titles(view) == ["Ещё?", "Привет *мир* 👋"] and notes(row(view, "Ещё?")) == ["#2"]
        assert [message["role"] for message in sent[-1]["messages"]] == ["system", "user", "assistant", "user"]

        # Without streaming, from the form for long questions, with another model.
        session, view = port.open("ask", preferences={"apiKey": KEY, "useStream": False})
        form = do(port, session, view, "Get Answer")
        submit(port, session, form, "Ask Grok", error="Type a question")
        answers.append((200, {"choices": [{"message": {"content": "Вот"}}]}))
        submit(port, session, form, "Ask Grok", question="Строка 1\nСтрока 2", model="grok-4.7")
        view = until(port, session, finished("Строка 1 Строка 2"))
        assert "Вот" in aside(view, "Строка 1 Строка 2") and (sent[-1]["stream"], sent[-1]["model"]) == (False, "grok-4.7")
        assert KEY.encode() not in stored(port)


def test_grok_keeps_what_the_settings_allow(data):
    answers, sent, answer = [], [], {"response": 0}
    with grok(answers, sent) as (origin, _), port_of("grok-ai", data, origin, copy=True, confirm=lambda _: answer) as port:
        def ask(session, view, question, text):
            answers.append(sse(text))
            port.search(session, question)
            do(port, session, view, "Get Answer")
            return until(port, session, finished(question))
        assert empty(port.open("history")[1]) == "No History"
        quiet = {"apiKey": KEY, "isHistoryPaused": True, "isAutoSaveConversation": False}
        session, view = port.open("ask", preferences=quiet)
        view = ask(session, view, "Тайна", "Молчу")
        assert "Тайна".encode() not in stored(port)
        assert do(port, session, view, "Start New Conversation")["mode"] == "unchanged"
        assert "saved" in said(do(port, session, view, "Save Answer", "Тайна"))
        view = do(port, session, view, "Save Conversation", "Тайна")
        assert "saved" in said(view) and "Save Conversation" not in buttons(view, row(view, "Тайна"))
        view = ask(session, view, "Дальше", "Идём")
        asked = len(calls(port, "confirm"))
        view = do(port, session, view, "Start New Conversation", "Тайна")
        assert titles(view) == ["Ask Grok"] and len(calls(port, "confirm")) == asked, "it is saved, so nothing is lost"

        session, view = port.open("ask", preferences={"apiKey": KEY})
        ask(session, view, "Кот?", "short Мяу")
        listed, view = port.open("history", preferences={"apiKey": KEY})
        assert titles(view) == ["Кот?"] and "Мяу" in aside(view, "Кот?")
        view = choose(port, listed, view, "saved")
        assert titles(view) == ["Тайна"]
        view = choose(port, listed, view, "conversations")
        assert titles(view) == ["Кот?", "Тайна"] and notes(row(view, "Тайна")) == ["2 answers"]
        assert titles(port.search(listed, "идём")) == ["Тайна"]
        view = port.search(listed, "")
        view = do(port, listed, view, "Continue Conversation", "Тайна")
        assert titles(view) == ["Дальше", "Тайна"]
        view = ask(listed, view, "Конец", "Да")
        assert [message["content"] for message in sent[-1]["messages"]][1:] == ["Тайна", "Молчу", "Дальше", "Идём", "Конец"]
        view = back(port, listed, view)
        assert titles(view) == ["Тайна", "Кот?"] and notes(row(view, "Тайна")) == ["3 answers"]
        assert do(port, listed, view, "Remove", "Кот?")["mode"] == "unchanged"
        answer.update(YES)
        assert titles(do(port, listed, view, "Remove", "Кот?")) == ["Тайна"]
        assert empty(do(port, listed, view, "Remove All")) == "No Conversations"
        view = choose(port, listed, view, "history")
        assert titles(view) == ["Конец", "Кот?"]
        assert empty(port.search(listed, "zzz")) == "No Matches"
        view = port.search(listed, "")
        assert empty(do(port, listed, view, "Remove All")) == "No History"


def test_grok_can_be_stopped_and_speaks(data):
    answers, sent, gate = [sse("late"), sse("Длинный ответ"), sse("last")], [], Event()
    tools = FakeTools(data)
    if MAC:
        tools.put("say", f"import time\ntext = sys.stdin.read()\nopen({str(tools.folder / 'spoken')!r}, 'w', encoding='utf-8').write(text)\ntime.sleep(0 if 'short' in text else 60)")
    with grok(answers, sent, gate=gate) as (origin, _), port_of("grok-ai", data, origin, env=tools.env) as port:
        session, view = port.open("ask", preferences={"apiKey": KEY})
        port.search(session, "Первый")
        view = do(port, session, view, "Get Answer")
        eventually(lambda: sent)
        view = port.refresh(session)
        assert "Thinking" in aside(view, "Первый")
        view = port.search(session, "Второй")
        view = do(port, session, view, "Stop", "Первый")
        assert view["root"]["props"]["searchText"] == "Первый" and titles(view) == ["Ask Grok"], "nothing had arrived"
        gate.set()
        eventually(lambda: len(answers) == 2)
        do(port, session, view, "Get Answer")
        view = until(port, session, finished("Первый"))
        assert "Длинный ответ" in aside(view, "Первый")
        view = do(port, session, view, "Speak Answer", "Первый")
        spoken = tools.folder / "spoken"
        eventually(lambda: spoken.exists() and spoken.read_text(encoding="utf-8") == "Длинный ответ")
        assert "Stop Speaking" in buttons(view, row(view, "Первый"))
        view = do(port, session, view, "Stop Speaking", "Первый")
        assert "Speak Answer" in buttons(view, row(view, "Первый"))


@contextmanager
def slow_answer(piece):
    """A server that sends one piece of an answer and then nothing until the test is over."""
    over = Event()

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            self.send_response(503)
            self.end_headers()

        def do_POST(self):
            self.rfile.read(int(self.headers["Content-Length"]))
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            self.wfile.write(sse(piece, end=None)[1].encode())
            self.wfile.flush()
            over.wait(60)

        def log_message(self, *_):
            pass
    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    server.daemon_threads = True
    server.handle_error = lambda *_: None
    Thread(target=server.serve_forever, daemon=True).start()
    try:
        yield f"http://127.0.0.1:{server.server_port}"
    finally:
        over.set()
        server.shutdown()
        server.server_close()


def test_grok_keeps_what_arrived_when_its_window_closes(data):
    own = {"apiKey": KEY, "useStream": True}
    with slow_answer("Начало") as origin, port_of("grok-ai", data, origin) as port:
        session, view = port.open("ask", preferences=own)
        port.search(session, "Долго?")
        do(port, session, view, "Get Answer")
        until(port, session, lambda view: "Долго?" in titles(view) and "Начало" in aside(view, "Долго?"))
        begun = time.monotonic()
        port.dispose(session)
        assert time.monotonic() - begun < 2, "Tezbar waits no longer"
        _, view = port.open("history", preferences=own)
        assert titles(view) == ["Долго?"] and "Начало" in aside(view, "Долго?") and "Stopped" in aside(view, "Долго?")


def test_grok_models_are_managed(data):
    answers, sent, answer, state = [sse("Хорошо")], [], {"response": 0}, [(503, "")]
    csv = 'act,prompt\n"Поэт, старый","Пиши ""стихи"""\n'
    library = [(500, ""), (200, csv)]
    downloads = Path(data) / "загрузки"
    downloads.mkdir()

    def routes(method, url, query, headers, body):
        if url.startswith("raw.githubusercontent.com/"):
            assert "authorization" not in headers
            return library.pop(0)
        assert headers["authorization"] == f"Bearer {KEY}"
        if method == "GET":
            return state[0]
        sent.append(body)
        return answers.pop(0)
    env = {"TEZBAR_PORT_FIXTURE_DOWNLOADS": str(downloads)}
    with web(routes) as (origin, _), port_of("grok-ai", data, origin, env, confirm=lambda _: answer) as port:
        session, view = port.open("model")
        assert titles(view) == ["Default", "Grok 4.7", "Grok 4.3"]
        do(port, session, view, "Refresh Models", "Default", error="Add your xAI API key")
        session, view = port.open("model", preferences={"apiKey": KEY})
        do(port, session, view, "Refresh Models", "Default", error="error 503")
        state[0] = (200, SERVICE)
        view = do(port, session, view, "Refresh Models", "Default")
        assert "2 models" in said(view) and titles(view) == ["Default", "Grok 4.7", "Grok 9 New"]

        form = do(port, session, view, "Create Model", "Default")
        for reason, change in [("Give the model a name", {}), ("0 to 2", {"name": "x", "temperature": "3"}), ("without spaces", {"name": "x", "other": "a b"})]:
            submit(port, session, form, "Save Model", error=reason, **change)
        view = submit(port, session, form, "Use a Library Prompt", name="Поэт", temperature="0,5")
        assert empty(view) == "The Prompt Library Could Not Be Loaded"
        view = do(port, session, view, "Try Again")
        assert titles(view) == ["Поэт, старый"] and empty(port.search(session, "zzz")) == "No Matching Prompts"
        view = port.search(session, "")
        form = do(port, session, view, "Use This Prompt")
        assert (fields(form)["prompt"]["defaultValue"], fields(form)["name"]["defaultValue"]) == ('Пиши "стихи"', "Поэт")
        view = submit(port, session, form, "Save Model", option="grok-9-new", pinned=True)
        assert "saved" in said(view) and titles(view)[0] == "Поэт" and row(view, "Поэт")["subtitle"] == "grok-9-new"
        view = do(port, session, view, "Unpin Model", "Поэт")
        assert titles(view)[:2] == ["Default", "Поэт"]

        asked, now = port.open("ask", preferences={"apiKey": KEY})
        choose(port, asked, now, next(value for value in choices(now) if value not in ("default", "grok-4.7", "grok-9-new")))
        port.search(asked, "Стих")
        do(port, asked, now, "Get Answer")
        until(port, asked, finished("Стих"))
        assert (sent[0]["model"], sent[0]["temperature"], sent[0]["messages"][0]["content"]) == ("grok-9-new", 0.5, 'Пиши "стихи"')

        view = do(port, session, view, "Export Models", "Поэт")
        file = next(downloads.iterdir())
        exported = json.loads(file.read_text(encoding="utf-8"))
        assert file.name in said(view) and sorted(model["name"] for model in exported.values()) == ["Default", "Поэт"]
        do(port, session, view, "Remove Model", "Поэт")
        answer.update(YES)
        view = do(port, session, view, "Remove Model", "Поэт")
        assert "Поэт" not in titles(view) and len(calls(port, "confirm")) == 2
        form = do(port, session, view, "Import Models", "Default")
        (Path(data) / "bad.json").write_text("[]")
        submit(port, session, form, "Import Models", error="Choose a file")
        submit(port, session, form, "Import Models", error="no exported models", file=[str(Path(data) / "bad.json")])
        view = submit(port, session, form, "Import Models", file=[str(file)])
        assert "2 models imported" in said(view) and "Поэт" in titles(view) and KEY.encode() not in stored(port)


if __name__ == "__main__":
    run(globals())
