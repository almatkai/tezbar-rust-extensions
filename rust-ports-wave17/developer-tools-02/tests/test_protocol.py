"""Protocol tests for the developer-tools-02 lane. Run through tools/verify.py."""
import base64
import hashlib
import json
import os
from pathlib import Path
from queue import Queue
import struct
import sys
from urllib.parse import parse_qs, unquote
import zlib

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import MAC, FakeTools, Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
READ, WRITE, PASTE = "host.clipboard.read", "host.clipboard.write", "host.clipboard.pasteText"
SELECT, WINDOW, CONFIRM = "host.selection.read", "host.window.visibility", "host.dialog.confirm"
OPEN, SETTINGS, REVEAL = "host.shell.open", "host.settings.open", "host.shell.reveal"


# ---- Helpers ----

class Desk:
    """A made-up clipboard, selection and window; nothing real is read or changed."""

    def __init__(self, copied="", selected="", picture=None):
        self.copied, self.selected, self.picture = copied, selected, picture
        self.pasted, self.visible, self.opened, self.asked, self.agrees = None, True, [], [], True
        self.effects = {READ: self.read, WRITE: self.write, PASTE: self.paste, SELECT: self.select,
                        WINDOW: self.show, OPEN: self.open, CONFIRM: self.confirm, SETTINGS: True}

    def read(self, params):
        if params.get("format") == "image":
            return {"data": self.picture} if self.picture else RuntimeError("No image")
        return self.copied

    def write(self, params):
        self.copied = params["text"]
        return True

    def paste(self, params):
        self.pasted = params["text"]
        return True

    def select(self, _):
        assert not self.visible, "Tezbar has to be hidden before the selection is read"
        return self.selected or RuntimeError("Nothing is selected")

    def show(self, params):
        self.visible = params["visible"]
        return True

    def open(self, params):
        self.opened.append(params["target"])
        return True

    def confirm(self, params):
        self.asked.append(params)
        return {"response": 1 if self.agrees else 0}


def desk(slug, data, copied="", selected="", *, picture=None, more=None, origin=None, env=None):
    it = Desk(copied, selected, picture)
    # The variables of this computer must not lead a test to real folders.
    clean = {name: str(Path(data) / "none") for name in ("CLAUDE_CONFIG_DIR", "XDG_STATE_HOME", "TEZBAR_PORT_FIXTURE_HOME", "TEZBAR_PORT_FIXTURE_TOOLS")}
    env = {**clean, "TEZBAR_PORT_FIXTURE_CLIPBOARD_FILES": "", **(env or {})}
    return it, Port(BINS, LANE, slug, data / "data", {**it.effects, **(more or {})}, origin=origin, env=env)


def again(port):
    """The same extension with the same data after a restart of the app."""
    port.frames = Queue()
    return port


class Tools(FakeTools):
    """Fake programs that Windows can start too."""

    def put(self, name, source):
        super().put(name, source)
        if os.name == "nt":
            (self.folder / f"{name}.cmd").write_text(f'@"{sys.executable}" -IB "%~dp0{name}" %*\n', encoding="utf-8")


def said(reply):
    """Everything the notices of a reply say."""
    parts = [reply.get("message"), *(e.get(key) for e in reply.get("effects") or [] for key in ("title", "message"))]
    return " ".join(filter(None, parts))


def prop(view, name):
    return view["root"]["props"].get(name)


def field(view, key):
    return next(n["props"] for n in nodes(view["root"]) if n["props"].get("id") == key and n["type"].startswith("Form."))


def descriptions(view):
    return {p.get("title", ""): p["text"] for p in items(view, "Form.Description")}


def item(view, title, kind="List.Item"):
    return next(p for p in items(view, kind) if p["title"] == title)


def empty(view, kind="List.EmptyView"):
    return items(view, kind)[0]


def dropdown(view):
    """The filter beside the search field."""
    return prop(view, "searchBarAccessory")["props"]


def labels(node):
    """The metadata rows below a node."""
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(node) if n["type"].endswith("Metadata.Label")}


def commands(slug):
    manifest = json.loads((LANE / slug / "extension.json").read_text(encoding="utf-8"))
    return [c["name"] for c in manifest["commands"]]


def offers(view, title, of=None):
    ids = of.get("actionIds") if of else None
    return any(a["title"] == title and (ids is None or a["id"] in ids) for a in view["actions"])


# ---- CyberChef ----

CHEF = "https://gchq.github.io/CyberChef"
# Every command with the operation that CyberChef has to show; the last four need no text.
RECIPES = {
    "to-base64": "To_Base64('A-Za-z0-9+/=')",
    "from-base64": "From_Base64('A-Za-z0-9+/=',true,false)",
    "csv-to-json": r"CSV_to_JSON(',','\r\n','Array of dictionaries')",
    "json-to-csv": r"JSON_to_CSV(',','\r\n')",
    "jwt-decode": "JWT_Decode()",
    "url-encode": "URL_Encode(false)",
    "url-decode": "URL_Decode()",
    "generate-qr-code": "Generate_QR_Code('PNG',5,4,'Medium')",
    "convert-area": "Convert_area('Square metre (sq m)','Square metre (sq m)')",
    "convert-mass": "Convert_mass('Yoctogram (yg)','Yoctogram (yg)')",
    "parse-color-code": "Parse_colour_code()",
    "unescape-string": "Unescape_string()",
    "escape-string": "Escape_string('Special chars','Single',false,true,false)",
    "convert-speed": "Convert_speed('Metres per second (m/s)','Metres per second (m/s)')",
    "convert-distance": "Convert_distance('Nanometres (nm)','Nanometres (nm)')",
    "to-upper-case": "To_Upper_case('All')",
    "regular-expression": "Regular_expression('User defined','',true,true,false,false,false,false,'Highlight matches')",
    "find-replace": "Find_/_Replace({'option':'Regex','string':''},'',true,false,true,false)",
    "pad-lines": "Pad_lines('Start',5,' ')",
    "sort": "Sort('Line feed',false,'Alphabetical (case sensitive)')",
    "count-occurrences": "Count_occurrences({'option':'Regex','string':''})",
    "unique": "Unique('Line feed',false)",
    "tail": "Tail('Line feed',10)",
    "head": "Head('Line feed',10)",
    "split": r"Split(',','\n')",
    "shuffle": "Shuffle('Line feed')",
    "reverse": "Reverse('Character')",
    "to-table": r"To_Table(',','\r\n',false,'ASCII')",
    "add-line-numbers": "Add_line_numbers()",
    "remove-line-numbers": "Remove_line_numbers()",
    "swap-case": "Swap_case()",
    "to-lower-case": "To_Lower_case()",
    "remove-whitespace": "Remove_whitespace(true,true,true,true,true,false)",
    "translate-date-time-format": "Translate_DateTime_Format('Standard date and time','DD/MM/YYYY HH:mm:ss','UTC','dddd Do MMMM YYYY HH:mm:ss Z z','UTC')",
    "to-unix-timestamp": "To_UNIX_Timestamp('Seconds (s)',true,true)",
    "from-unix-timestamp": "From_UNIX_Timestamp('Seconds (s)')",
    "parse-date-time": "Parse_DateTime('Standard date and time','DD/MM/YYYY HH:mm:ss','UTC')",
    "extract-file-paths": "Extract_file_paths(true,true,false,false,false)",
    "extract-dates": "Extract_dates(false)",
    "extract-email-addresses": "Extract_email_addresses(false,false,false)",
    "extract-domains": "Extract_domains(false,false,false)",
    "extract-ip-addresses": "Extract_IP_addresses(true,false,false,false,false,false)",
    "generic-code-beautify": "Generic_Code_Beautify()",
    "md5": "MD5()",
    "syntax-highlighter": "Syntax_highlighter('auto detect')",
    "render-markdown": "Render_Markdown(false,true)",
    "javascript-minify": "JavaScript_Minify()",
    "javascript-beautify": r"JavaScript_Beautify('\t','Auto',true,true)",
    "json-beautify": "JSON_Beautify('    ',false,true)",
    "json-minify": "JSON_Minify()",
    "sql-beautify": r"SQL_Beautify('\t')",
    "css-beautify": r"CSS_Beautify('\t')",
    "css-minify": "CSS_Minify(false)",
    "diff": r"Diff('\n\n','Character',true,true,false,false)",
    "to-snake-case": "To_Snake_case(false)",
    "to-kebab-case": "To_Kebab_case(false)",
    "to-camel-case": "To_Camel_case(false)",
    "generate-uuid": "Generate_UUID()",
    "generate-lorem-ipsum": "Generate_Lorem_Ipsum(3,'Paragraphs')",
    "pseudo": "Pseudo-Random_Number_Generator(32,'Hex')",
    "get-time": "Get_Time('Seconds (s)')",
}
FROM_NOTHING = ["generate-uuid", "generate-lorem-ipsum", "pseudo", "get-time"]


def recipe(link, home=CHEF):
    """The recipe and the input text of a link."""
    assert link.startswith(home + "/#"), link
    parts = {key: unquote(value) for key, value in (part.split("=", 1) for part in link.split("#", 1)[1].split("&"))}
    text = parts.pop("input", None)
    return parts["recipe"], None if text is None else base64.b64decode(text).decode()


def test_cyberchef_every_command_opens_its_recipe(data):
    assert sorted([*RECIPES, "search"]) == sorted(commands("cyberchef"))
    text = "a+b/c=1, Привет 👋\n"
    it, port = desk("cyberchef", data, selected=text)
    with port:
        for name, operation in RECIPES.items():
            it.visible = True
            _, reply = port.open(name)
            wanted = (operation, None if name in FROM_NOTHING else text)
            assert (reply["mode"], recipe(it.opened[-1])) == ("no-view", wanted), (name, it.opened[-1])
            assert "Opened" in said(reply) and not it.visible, (name, reply)
    assert len(it.opened) == len(RECIPES)


def test_cyberchef_text_sources_and_own_instance(data):
    it, port = desk("cyberchef", data, copied="copied")
    with port:
        port.open("md5", preferences={"cyberChefUrl": "http://localhost:8000/chef/"})
        assert recipe(it.opened[-1], "http://localhost:8000/chef") == ("MD5()", "copied")
        port.open("md5", preferences={"cyberChefUrl": "not an address"}, error="not a web address")
        it.copied = ""
        port.open("md5", error="no text")
        assert it.visible, "The reason has to be seen"
        long = "é" * 5000
        it.selected, it.visible = long, True
        _, reply = port.open("md5")
        assert recipe(it.opened[-1]) == ("MD5()", None) and it.copied == long and "clipboard" in said(reply), reply


def test_cyberchef_search(data):
    broken = [True]

    def routes(method, host, path, query, headers, body):
        assert (method, host) == ("GET", "raw.githubusercontent.com") and path.endswith("Categories.json"), (host, path)
        if broken[0]:
            return 429, "slow down"
        return 200, [{"name": "Favourites", "ops": []}, {"name": "Hashing", "ops": ["MD5", "SHA2"]}, {"name": "More", "ops": ["MD5", "Find / Replace"]}]

    with web(routes) as (origin, _):
        it, port = desk("cyberchef", data, copied="text", origin=origin)
        with port:
            key, view = port.open("search")
            assert "rate limiting" in empty(view)["description"], view
            broken[0] = False
            view = port.act(key, action(view, "Refresh"))
            assert titles(view) == ["MD5", "SHA2", "Find / Replace"], view
            reply = port.act(key, action(view, "Open Recipe in CyberChef", item(view, "Find / Replace")))
            assert recipe(it.opened[-1]) == ("Find_/_Replace()", "text") and "Opened" in said(reply)
            broken[0] = True
            assert len(titles(port.refresh(key))) == 3, "A failed refresh keeps the list"


# ---- Transform ----

def pretty(value):
    return json.dumps(value, indent=2, ensure_ascii=False)


# Every command with a text and what has to come out.
CONVERTED = {
    "css-to-js": ("a { color: red; border-top-width: 0 }", pretty({"a": {"color": "red", "borderTopWidth": "0"}})),
    "html-to-jsx": ('<label for="a" style="color: red">Имя</label>', "<label htmlFor=\"a\" style={{color: 'red'}}>Имя</label>"),
    "html-to-markdown": ("<h1>Да</h1><p><em>a</em> <code>b</code></p>", "# Да\n\n*a* `b`"),
    "html-to-pug": ('<section><a href="/y">Да</a></section>', 'section\n  a(href="/y") Да'),
    "markdown-to-pug": ("## Да", "h2 Да"),
    "js-object-to-json": ("{ 'k': null, n: -1.5, }", pretty({"k": None, "n": -1.5})),
    "json-to-big-query": ('{"имя": "x"}', pretty([{"name": "имя", "type": "STRING", "mode": "NULLABLE"}])),
    "json-to-go-bson": ('{"k": true}', 'bson.M{\n\t"k": true,\n}'),
    "json-to-go-struct": ('{"ok": true}', 'type AutoGenerated struct {\n\tOk bool `json:"ok"`\n}'),
    "json-to-graphql": ('{"s": "x", "ok": false}', "type Root {\n  s: String\n  ok: Boolean\n}"),
    "json-to-js-object": ('{"k": [null], "s": "it\'s"}', '{\n  k: [\n    null,\n  ],\n  s: "it\'s",\n}'),
    "json-to-jsdoc": ('{"s": "x"}', "/**\n * @typedef {Object} Root\n * @property {string} s\n */"),
    "json-to-json-schema": ('{"s": "x"}', pretty({"$schema": "http://json-schema.org/draft-07/schema#", "title": "Root", "type": "object",
                                                 "properties": {"s": {"type": "string"}}, "required": ["s"]})),
    "json-to-kotlin": ('{"s": "x", "r": 1.5}', "data class Root(\n    val s: String,\n    val r: Double,\n)"),
    "json-to-toml": ('{"n": 1, "s": "й"}', 'n = 1\ns = "й"'),
    "json-to-typescript-type": ('{"s": "x"}', "export type Root = {\n  s: string;\n};"),
    "json-to-typescript-interface": ('{"n": 1}', "export interface Root {\n  n: number;\n}"),
    "json-to-yaml": ('{"s": "й", "n": []}', "s: й\n'n': []\n"),
    "json-to-string": ('[1, "a"]', '"[1, \\"a\\"]"'),
    "markdown-to-html": ("*да* `b`", "<p><em>да</em> <code>b</code></p>"),
    "pug-to-html": ("ul\n  li да\n  li b", "<ul><li>да</li><li>b</li></ul>"),
    "pug-to-markdown": ("p\n  strong да", "**да**"),
    "string-to-color": ("rgb(255, 0, 0)", "#ff0000"),
    "string-to-regex": ("cat car", "/ca[tr]/"),
    "string-to-json": ('"[1, \\"a\\"]"', '[1, "a"]'),
    "toml-to-json": ("d = [1.5, true]", pretty({"d": [1.5, True]})),
    "toml-to-yaml": ('[a]\nb = "c"', "a:\n  b: c\n"),
    "yaml-to-json": ("- да\n- null", pretty(["да", None])),
    "yaml-to-toml": ("a: 1\nb: x", 'a = 1\nb = "x"'),
}


def test_transform_every_command_converts_and_copies(data):
    assert sorted(CONVERTED) == sorted(commands("transform"))
    it, port = desk("transform", data)
    wrong = []
    with port:
        for name, (text, wanted) in CONVERTED.items():
            key, view = port.open(name)
            view = port.act(key, field(view, "input")["actionId"], value=text)
            shown = descriptions(view)
            got = shown.get("Output", shown.get("hex"))
            title = "Copy hex" if name == "string-to-color" else "Copy Result"
            if got != wanted:
                wrong.append((name, shown))
                continue
            it.copied = ""
            assert "Copied" in said(port.act(key, action(view, title), input=text)), name
            assert it.copied == wanted, (name, it.copied)
            port.dispose(key)
    assert not wrong, wrong


def test_transform_form(data):
    it, port = desk("transform", data, copied='{"b": 2}')
    with port:
        key, view = port.open("json-to-yaml")
        live = field(view, "input")["actionId"]
        view = port.act(key, live, value='{"a": ')
        assert "Invalid input" in descriptions(view) and not offers(view, "Copy Result"), view
        view = port.act(key, live, value='{"a": 1}')
        assert descriptions(view)["Output"] == "a: 1\n" and field(view, "input")["actionId"] == live
        # The copy takes what the form holds, even if the last key press has not arrived.
        port.act(key, action(view, "Copy Result"), input='{"a": 3}')
        assert it.copied == "a: 3\n"
        it.copied = '{"b": 2}'
        view = port.act(key, action(view, "Use Copied Text"), input='{"a": 3}')
        shown = field(view, "input")
        assert (shown["value"], shown["replacementBase"]) == ('{"b": 2}', '{"a": 3}') and descriptions(view)["Output"] == "b: 2\n"
        port.act(key, action(view, "Paste to Active App"), input='{"b": 2}')
        assert it.pasted == "b: 2\n"
        view = port.act(key, action(view, "Clear"), input='{"b": 2}')
        assert field(view, "input")["value"] == "" and not offers(view, "Copy Result")
        it.copied = ""
        port.act(key, action(view, "Use Copied Text"), error="no text")
        key, view = port.open("string-to-regex")
        port.act(key, field(view, "input")["actionId"], value="a b,c")
        view = port.act(key, field(view, "splitBy")["actionId"], value=",")
        assert descriptions(view)["Output"] == "/(?:c|a b)/", view
        view = port.act(key, field(view, "input")["actionId"], value="й" * 700_000)
        assert "longer than" in descriptions(view)["Invalid input"]


# ---- Hexlify ----

def test_hexlify(data):
    it, port = desk("hexlify", data, copied="Привет 👋")
    with port:
        _, reply = port.open("hexlify")
        assert it.copied == "Привет 👋".encode().hex() and "Copied" in said(reply)
        port.open("unhexlify")
        assert it.copied == "Привет 👋"
        port.open("unhexlify", error="not a hex digit")
        it.copied = "abc"
        port.open("unhexlify", error="odd number")
        it.copied = "ff"
        port.open("unhexlify", error="UTF-8")
        assert it.copied == "ff", "A failure leaves the clipboard alone"
        it.copied = " "
        port.open("hexlify", error="no text")


# ---- Text Shortcuts ----

def test_text_shortcuts_run_built_in_ones(data):
    it, port = desk("text-shortcuts", data, selected="привет мир")
    with port:
        key, view = port.open("shortcut-library")
        assert view["root"]["type"] == "Grid" and prop(view, "columns") == 8 and len(items(view, "Grid.Item")) == 51, view
        reply = port.act(key, action(view, "Paste to Active App", item(view, "UPPER CASE", "Grid.Item")))
        assert it.pasted == "ПРИВЕТ МИР" and not it.visible and "Pasted" in said(reply)
        # Used ones come first, and the other action copies.
        it.visible = True
        key, view = port.open("shortcut-library", preferences={"primaryAction": "Copy", "layout": "List", "closeMainWindow": False, "markdown": False})
        assert titles(view)[0] == "UPPER CASE" and "Strong" not in titles(view) and prop(view, "isShowingDetail"), titles(view)[:5]
        port.act(key, action(view, "Copy to Clipboard", item(view, "Base64 Encode")))
        assert it.copied == base64.b64encode("привет мир".encode()).decode() and it.visible
        # A failing step is told and nothing is replaced.
        it.pasted, it.selected = None, "это не base64"
        port.act(key, action(view, "Paste to Active App", item(view, "Base64 Decode")), error="ase64")
        assert it.pasted is None and it.visible


def test_text_shortcuts_filter_and_preview(data):
    it, port = desk("text-shortcuts", data, copied="a_b")
    with port:
        key, view = port.open("shortcut-library", preferences={"layout": "List"})
        view = port.act(key, dropdown(view)["actionId"], value="Case")
        assert "MD5" not in titles(view) and "camelCase" in titles(view)
        row = next(n for n in nodes(view["root"]) if n["props"].get("title") == "snake_case to camelCase")
        assert "aB" in row["children"][0]["props"]["markdown"] and labels(row["children"][0])["Tags"] == "Case", row
    with again(port):
        _, view = port.open("shortcut-library")
        assert dropdown(view)["value"] == "Case", "The tag is remembered"
        _, view = port.open("shortcut-library", preferences={"rememberTag": False})
        assert dropdown(view)["value"] == ""


def test_text_shortcuts_create_edit_remove(data):
    it, port = desk("text-shortcuts", data, selected="a-b")
    with port:
        key, view = port.open("create-shortcut")
        port.act(key, action(view, "Save Shortcut"), error="name")
        view = port.act(key, action(view, "Add Step: Replace"), **{"name": "Мой", "step0-0": "<$TEXT$>", "tags": ["Format"]})
        assert field(view, "name")["defaultValue"] == "Мой" and field(view, "step0-0")["defaultValue"] == "<$TEXT$>"
        values = {"name": "Мой", "tags": ["Format"], "step0-0": "<$TEXT$>", "step1-0": "/(/g", "step1-1": "+"}
        port.act(key, action(view, "Save Shortcut"), error="Step 2", **values)
        view = port.act(key, action(view, "Save Shortcut"), **{**values, "step1-0": "-"})
        assert "saved" in said(view) and not field(view, "name")["defaultValue"]

        key, view = port.open("shortcut-library")
        mine = item(view, "Мой", "Grid.Item")
        port.act(key, action(view, "Paste to Active App", mine))
        assert it.pasted == "<a+b>", it.pasted
        view = port.act(key, action(view, "Edit Shortcut", mine))
        assert field(view, "step1-1")["defaultValue"] == "+", view
        view = port.act(key, prop(view, "backActionId"))
        view = port.act(key, action(view, "Edit Shortcut", item(view, "Мой", "Grid.Item")))
        view = port.act(key, action(view, "Remove Last Step"), **{"name": "Наш"})
        view = port.act(key, action(view, "Save Shortcut"), **{"name": "Наш", "step0-0": "<$TEXT$>"})
        assert "Наш" in titles(view, "Grid.Item") and "Мой" not in titles(view, "Grid.Item")
        it.agrees = False
        port.act(key, action(view, "Remove Shortcut", item(view, "Наш", "Grid.Item")))
        _, again = port.open("shortcut-library")
        assert "Наш" in titles(again, "Grid.Item") and "Наш" in it.asked[-1]["message"]
        it.agrees = True
        view = port.act(key, action(view, "Remove Shortcut", item(view, "Наш", "Grid.Item")))
        assert "Наш" not in titles(view, "Grid.Item") and len(items(view, "Grid.Item")) == 51

        key, view = port.open("run-shortcut-now")
        view = port.act(key, action(view, "Add Step: Name Case"), **{"step0-0": "$TEXT$ x"})
        port.act(key, action(view, "Copy to Clipboard"), **{"step0-0": "$TEXT$ x", "step1-0": "UPPER CASE"})
        assert it.copied == "A-B X", it.copied


def test_text_shortcuts_menu(data):
    trays = []
    tray = {"host.tray.set": lambda params: trays.append(params) or {"ok": True}, "host.tray.remove": {"ok": True},
            "host.background.retain": {"retained": True}, "host.background.release": {"retained": False}}
    it, port = desk("text-shortcuts", data, selected="x", more=tray)
    key = "shortcut-library-menu-bar"

    def entry(title):
        return next(row["id"] for group in trays[-1]["items"] for row in [group, *group.get("items", [])] if row["title"] == title)

    def click(title, **more):
        it.visible = False
        port.request("background.event", resourceId=key, actionId=entry(title), **more)

    with port:
        port.open("shortcut-library-menu-bar", preferences={"primaryAction": "Copy", "time": False})
        assert [i["title"] for i in trays[-1]["items"] if i.get("kind") == "submenu"] == ["Annotation", "Case", "Coder", "Deletion", "Format", "Markdown"]
        click("Strong")
        assert it.copied == "**x**"
        old = entry("Strong")
        session, view = port.open("create-shortcut")
        port.act(session, action(view, "Save Shortcut"), name="Мой", tags=[], **{"step0-0": "$TEXT$!"})
        click("Мой")
        assert it.copied == "x!"
        port.request("background.event", resourceId=key, actionId=old, error="no longer available")
    with again(port):
        assert port.request("background.activate", key=key, data={}) is True
        assert "Time" not in [i["title"] for i in trays[-1]["items"]]
        click("Heading 1")
        assert it.copied == "# x"
        click("Open Settings")
        click("Remove This Menu")
        assert [name for name, _ in port.calls][-2:] == ["host.background.release", "host.tray.remove"]


# ---- Quick LaTeX ----

SVG = "<?xml version='1.0' encoding='UTF-8'?>\n<svg xmlns='http://www.w3.org/2000/svg' width='20pt' height='10pt' viewBox='0 0 20 10'><path d='M0 0'/></svg>"


def test_quick_latex(data):
    broken, copied = [True], []

    def routes(method, host, path, query, headers, body):
        assert host == "latex.codecogs.com", host
        if broken[0]:
            return 503, "busy"
        kind = path[1:].split(".")[0]
        return 200, {"svg": SVG, "png": b"\x89PNG\r\n\x1a\nx", "gif": b"GIF89a", "pdf": b"<html>expired</html>"}[kind]

    def write(params):
        copied.extend(params["paths"])
        return {"ok": True}

    with web(routes) as (origin, seen):
        it, port = desk("quick-latex", data, origin=origin, more={"host.clipboard.writeFiles": write})
        with port:
            key, view = port.open("quick-latex", arguments={"latex": r"\frac{a}{b}"})
            assert "could not be drawn" in empty(view)["title"] and prop(view, "__hasServerSearch"), view
            broken[0] = False
            view = port.act(key, action(view, "Refresh"))
            assert titles(view) == [r"\frac{a}{b}"] and prop(view, "searchText") == r"\frac{a}{b}", view
            picture = items(view, "List.Item.Detail")[0]["markdown"]
            drawing = base64.b64decode(picture.split("base64,")[1].rstrip(")")).decode()
            assert 'fill="#fff"' in drawing and "M0 0" in drawing, drawing
            view = port.search(key, r"x^2 + й")
            assert unquote(seen[-1][3]) == r"x^2 + й" and titles(view) == [r"x^2 + й"], seen[-1]
            assert "Copied" in said(port.act(key, action(view, "Copy as PNG")))
            assert unquote(seen[-1][3]) == r"\dpi{512}\bg{transparent}x^2 + й" and Path(copied[-1]).read_bytes().startswith(b"\x89PNG")
            port.act(key, action(view, "Copy as SVG"))
            text = Path(copied[-1]).read_text(encoding="utf-8")
            assert 'width="500"' in text and 'viewBox="0 0 50 50"' in text and copied[-1].endswith(".svg"), text
            port.act(key, action(view, "Copy as PDF"), error="did not return a picture")
            assert len(copied) == 2
            broken[0] = True
            port.act(key, action(view, "Copy as GIF"), error="503")
            view = port.search(key, "")
            assert empty(view)["description"], view


def test_quick_latex_settings_are_checked(data):
    with web(lambda *_: (200, SVG)) as (origin, seen):
        _, port = desk("quick-latex", data, origin=origin)
        with port:
            key, view = port.open("quick-latex", preferences={"background": "white}\\input{x"})
            assert titles(view) == ["LaTeX"]
            port.act(key, action(view, "Copy as SVG"), error="Background Color")
            key, view = port.open("quick-latex", preferences={"svgWidth": '5" onload="x'})
            port.act(key, action(view, "Copy as SVG"), error="SVG width")
            view = port.search(key, "x" * 5000)
            assert "too long" in empty(view)["description"]


# ---- Exif ----

def photo(fields=True):
    """A small PNG file, with a camera, an exposure and a place in it."""
    def chunk(kind, body):
        return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))

    def table(start, rows):
        """One TIFF directory; long values follow it."""
        head, tail = struct.pack("<H", len(rows)), b""
        after = start + 2 + 12 * len(rows) + 4
        for tag, kind, count, value in rows:
            if len(value) > 4:
                head += struct.pack("<HHII", tag, kind, count, after + len(tail))
                tail += value + b"\0" * (len(value) % 2)
            else:
                head += struct.pack("<HHI", tag, kind, count) + value.ljust(4, b"\0")
        return head + struct.pack("<I", 0) + tail

    def angle(*parts):
        return b"".join(struct.pack("<II", part, 1) for part in parts)

    model = "Камера 1".encode() + b"\0"
    link = struct.pack("<I", 0)
    first = table(8, [(0x110, 2, len(model), model), (0x8769, 4, 1, link), (0x8825, 4, 1, link)])
    at_camera = 8 + len(first)
    camera = table(at_camera, [(0x829A, 5, 1, struct.pack("<II", 1, 200))])
    at_place = at_camera + len(camera)
    place = table(at_place, [(1, 2, 2, b"S\0"), (2, 5, 3, angle(33, 51, 36)), (3, 2, 2, b"E\0"), (4, 5, 3, angle(151, 12, 0))])
    first = table(8, [(0x110, 2, len(model), model), (0x8769, 4, 1, struct.pack("<I", at_camera)), (0x8825, 4, 1, struct.pack("<I", at_place))])
    tiff = b"II*\0" + struct.pack("<I", 8) + first + camera + place
    size = struct.pack(">IIBBBBB", 4, 2, 8, 2, 0, 0, 0)
    pixels = zlib.compress(b"".join(b"\0" + b"\x40" * 12 for _ in range(2)))
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", size) + (chunk(b"eXIf", tiff) if fields else b"") + chunk(b"IDAT", pixels) + chunk(b"IEND", b"")


def test_exif_file(data):
    path = data / "Моё фото.png"
    path.write_bytes(photo())
    it, port = desk("exif", data)
    with port:
        key, view = port.open("show-exif-data-for-image", arguments={"url": str(path)})
        rows = labels(view["root"])
        assert rows["Name"] == "Моё фото.png" and rows["Model"] == "Камера 1" and rows["ExposureTime"] == "1/200 s" and rows["Image Width"] == "4 px", rows
        assert "-33.86, 151.2" in prop(view, "markdown") and "data:image/" in prop(view, "markdown"), prop(view, "markdown")[-600:]
        port.act(key, action(view, "Open in OpenStreetMap"))
        assert "mlat=-33.86&mlon=151.2" in it.opened[-1]
        port.act(key, action(view, "Copy JSON"))
        assert json.loads(it.copied)["Image"]["Model"] == "Камера 1", it.copied
        view = port.act(key, action(view, "View Raw Tags"))
        assert '"Model": "Камера 1"' in prop(view, "markdown")
        view = port.act(key, prop(view, "backActionId"))
        assert "Where it was taken" in prop(view, "markdown")


def test_exif_sources(data):
    plain, tagged = data / "plain.png", data / "tagged.png"
    plain.write_bytes(photo(False))
    tagged.write_bytes(photo())
    show = "show-exif-data-for-image"
    it, port = desk("exif", data, copied=str(plain), env={"TEZBAR_PORT_FIXTURE_CLIPBOARD_FILES": str(tagged)})
    with port:
        assert labels(port.open(show)[1]["root"])["Name"] == "tagged.png", "A copied file comes first"
    it, port = desk("exif", data, copied=f'"{plain}"')
    with port:
        key, view = port.open(show)
        assert labels(view["root"])["Name"] == "plain.png" and "no metadata" in prop(view, "markdown"), view
        it.copied, it.picture = "some words", base64.b64encode(photo()).decode()
        assert labels(port.refresh(key)["root"])["Model"] == "Камера 1"
        it.picture = None
        view = port.refresh(key)
        assert "Copy an image" in empty(view)["description"]
        for given, reason in [("words", "full path"), (str(data / "gone.png"), "not found"), (str(data), "folder")]:
            assert reason in empty(port.open(show, arguments={"url": given})[1])["description"], given
        broken = data / "broken.png"
        broken.write_bytes(photo()[:60])
        port.open(show, arguments={"url": str(broken)})
        broken.write_bytes(b"not an image")
        assert empty(port.open(show, arguments={"url": str(broken)})[1])["description"]


def test_exif_from_the_web_and_the_browser(data):
    answer = [(500, "no")]

    def routes(method, host, path, query, headers, body):
        assert (host, path) == ("img.example", "/a.png"), (host, path)
        return answer[0]

    launched = []
    link = "https://img.example/a.png"
    with web(routes) as (origin, _):
        it, port = desk("exif", data, origin=origin, more={"host.window.launchCommand": lambda p: launched.append(p) or True},
                        env={"TEZBAR_PORT_FIXTURE_TAB": link})
        with port:
            port.open("show-exif-data-for-image-browser")
            assert launched == [{"commandName": "show-exif-data-for-image", "launchContext": {"url": link}}], launched
            opening = dict(sessionId="s1", commandName="show-exif-data-for-image", argumentValues={}, preferences={}, launchContext=launched[0]["launchContext"])
            view = port.request("session.open", **opening)
            assert "500" in empty(view)["description"], view
            answer[0] = (200, "<html>", {"Content-Type": "text/html"})
            assert "web page" in empty(port.refresh("s1"))["description"]
            answer[0] = (200, photo(), {"Content-Type": "image/png"})
            view = port.act("s1", action(port.refresh("s1"), "Refresh"))
            assert labels(view["root"])["Name"] == "a.png"
            port.act("s1", action(view, "Open Image in Browser"))
            assert it.opened == [link]
    _, port = desk("exif", data, env={"TEZBAR_PORT_FIXTURE_TAB": "about:blank"})
    with port:
        port.open("show-exif-data-for-image-browser", error="does not show a web address")


# ---- Sesh ----

SESSIONS = [
    {"Name": "api", "Src": "tmux", "Alias": "a", "Windows": 2, "Attached": 1, "Worktree": {"Number": 7, "Repo": "o/r", "Title": "Fix"}},
    {"Name": "Документы", "Src": "config", "Alias": "doc", "AliasAutoConnect": True},
]
WINDOWS = [{"Name": "logs", "Index": 1, "Active": True, "Path": "/x"}, {"Name": "sh", "Index": 2}, {"Name": "sh", "Index": 3}]
SESH = f"""
import os
args = sys.argv[1:]
if os.path.exists(__file__ + ".broken"):
    sys.exit("server not found")
if args[0] == "list":
    print(json.dumps([row for row in {SESSIONS!r} if "--tmux" not in args or row["Src"] == "tmux"]))
elif args[:2] == ["window", "list"]:
    print(json.dumps({WINDOWS!r}))
"""


def sesh(data, **more):
    tools = Tools(data, sesh=SESH, tmux="", open="")
    it, port = desk("sesh", data, env={**tools.env, **more.pop("env", {})}, **more)
    return tools, it, port


def last(tools):
    """The last start of sesh or tmux; on macOS `open` shows the terminal after it."""
    return [call for call in tools.calls() if call[0] != "open"][-1]


def test_sesh_sessions(data):
    tools, it, port = sesh(data)
    with port:
        key, view = port.open("cmd-connect")
        assert titles(view) == ["api", "Документы"] and tools.calls("sesh")[0][1:] == ["list", "--json", "--hide-duplicates"], tools.calls()
        port.act(key, action(view, "Open Issue or Pull Request", item(view, "api")))
        assert it.opened == ["https://github.com/o/r/issues/7"]
        reply = port.act(key, action(view, "Connect to Session", item(view, "Документы")))
        assert last(tools) == ["sesh", "connect", "--switch", "Документы"] and not it.visible and "Connected" in said(reply)
        assert bool(tools.calls("open")) == MAC
        before = len(tools.calls("sesh"))
        view = port.search(key, "док")
        assert titles(view) == ["Документы"] and len(tools.calls("sesh")) == before
        port.search(key, "doc")
        assert last(tools)[1:] == ["connect", "--switch", "Документы"] and len(tools.calls("sesh")) == before + 1, "The alias connects at once"
        port.search(key, "/a")
        assert last(tools)[1:] == ["connect", "--switch", "api"], "So does a slash with an alias"

        view = port.search(key, "")
        view = port.act(key, action(view, "Search Windows", item(view, "api")))
        assert titles(view) == ["logs", "sh", "sh"], view
        view = port.search(key, "3")
        assert [i["id"] for i in items(view)] == ["window-api-3", "new"], "A number finds its window"
        view = port.search(key, "new one")
        port.act(key, action(view, "Create Window"))
        assert last(tools) == ["sesh", "window", "connect", "--switch", "--target", "api", "--new", "--", "new one"], last(tools)
        view = port.act(key, prop(view, "backActionId"))
        assert len(titles(view)) == 2


def test_sesh_windows(data):
    tools, it, port = sesh(data)
    with port:
        key, view = port.open("cmd-connect-window")
        assert titles(view) == ["logs", "sh", "sh"] and "--tmux" in tools.calls("sesh")[0]
        port.act(key, action(view, "Connect to Window", item(view, "logs")))
        assert last(tools) == ["sesh", "window", "connect", "--switch", "--target", "api", "--", "logs"], last(tools)
        port.act(key, action(view, "Connect to Window", items(view)[2]))
        assert tools.calls("tmux") == [["tmux", "select-window", "-t", "=api:3"]] and last(tools) == ["sesh", "connect", "--switch", "api"], tools.calls()
        _, view = port.open("cmd-search")
        assert titles(view) == ["api", "Документы", "logs", "sh", "sh"], titles(view)


def test_sesh_failures(data):
    tools, it, port = sesh(data)
    broken = tools.folder / "sesh.broken"
    broken.write_text("")
    with port:
        key, view = port.open("cmd-connect")
        assert "upgrade" in empty(view)["title"], view
        broken.unlink()
        view = port.act(key, action(view, "Refresh"))
        assert len(titles(view)) == 2 and "--no-cache" in last(tools)
        broken.write_text("")
        port.act(key, action(view, "Connect to Session", item(view, "api")), error="server not found")
    _, port = desk("sesh", data)
    with port:
        key, view = port.open("cmd-search")
        assert "isn't installed" in empty(view)["title"]
        port.act(key, action(view, "Open Settings"))
        port.open("cmd-connect-clipboard-worktree", error="not installed")


def test_sesh_worktrees(data):
    link = "https://github.com/o/r/pull/12"
    tools, it, port = sesh(data, env={"TEZBAR_PORT_FIXTURE_TAB": link})
    with port:
        port.open("cmd-connect-browser-worktree")
        assert last(tools) == ["sesh", "worktree", "connect", "--browser", "--switch"], last(tools)
        port.open("cmd-connect-clipboard-worktree", error="The clipboard does not hold")
        it.copied = link + "\n"
        port.open("cmd-connect-clipboard-worktree")
        assert last(tools)[1:] == ["worktree", "connect", "--clipboard", "--switch"]


# ---- SVGR ----

ICON = '<svg xmlns="http://www.w3.org/2000/svg" width="24"><!-- note --><path stroke-width="1.5" d="M0 0h1"/></svg>'


def test_svgr(data):
    it, port = desk("svgr", data)
    with port:
        key, view = port.open("index")
        port.act(key, action(view, "Copy to Clipboard"), error="Paste the code")
        port.act(key, action(view, "Copy to Clipboard"), svg="<svg><g></svg>", componentName="", error=" ")
        port.act(key, action(view, "Copy to Clipboard"), svg=ICON, componentName="my-icon")
        assert "const MyIcon = (props) => (" in it.copied and "strokeWidth={1.5}" in it.copied and "note" not in it.copied, it.copied
        view = port.act(key, action(view, "Customize SVGR Settings"), svg=ICON, componentName="my-icon")
        assert field(view, "set-svgo")["defaultValue"] is True and field(view, "set-exportType")["defaultValue"] == "default"
        view = port.act(key, action(view, "Save SVGR Settings"), **{"set-typescript": True, "set-memo": True, "set-exportType": "named", "set-dimensions": True})
        assert "saved" in said(view) and field(view, "svg")["defaultValue"] == ICON, view
        port.act(key, action(view, "Paste in Active App"), svg=ICON, componentName="my-icon")
        assert "SVGProps<SVGSVGElement>" in it.pasted and "memo(" in it.pasted and "export { " in it.pasted, it.pasted
        it.agrees = False
        port.act(key, action(view, "Restore Default SVGR Settings"), svg=ICON)
        port.act(key, action(view, "Copy to Clipboard"), svg=ICON, componentName="A")
        assert "memo(" in it.copied and len(it.asked) == 1
        it.agrees = True
        view = port.act(key, action(view, "Restore Default SVGR Settings"), svg=ICON)
        port.act(key, action(view, "Copy to Clipboard"), svg=ICON, componentName="A")
        assert "memo(" not in it.copied and "restored" in said(view)

        port.act(key, action(view, "Open SVGO Settings"), svg=ICON)
        config = Path(it.opened[-1])
        assert json.loads(config.read_text(encoding="utf-8"))["plugins"], config
        config.write_text("{", encoding="utf-8")
        port.act(key, action(view, "Copy to Clipboard"), svg=ICON, componentName="A", error="not valid JSON")
        view = port.act(key, action(view, "Restore Default SVGO Settings"), svg=ICON)
        port.act(key, action(view, "Copy to Clipboard"), svg=ICON, componentName="A")
        assert it.copied.startswith("import * as React"), it.copied


# ---- Skills ----

FOUND = {"skills": [{"source": "acme/kit", "skillId": "review", "name": "Review", "installs": 12345},
                    {"source": "acme/kit", "skillId": "review", "name": "twice"},
                    {"source": "other/x", "skillId": "review", "name": "Other Review", "installs": 5}, {"bad": 1}]}
SKILL = "---\nname: review\ndescription: Проверяет код\nlicense: MIT\nallowed-tools: [Bash, Read]\n---\n\n# Review\n\nText.\n"
RUNNER = """
import os
args = sys.argv[1:]
base = os.path.dirname(os.path.abspath(__file__))
args = args[2:]
if args[0] == "list":
    with open(os.path.join(base, "list.json"), encoding="utf-8") as file:
        sys.stdout.write(json.dumps(json.load(file)))
elif os.path.exists(os.path.join(base, "broken")):
    sys.exit("npm error: no network")
elif args[0] == "remove":
    with open(os.path.join(base, "list.json"), "w") as file:
        file.write("[]")
"""


def tree(folder):
    """The number git gives a folder of plain files."""
    def number(kind, body):
        return hashlib.sha1(f"{kind} {len(body)}\0".encode() + body).digest()

    rows = [f"100644 {path.name}\0".encode() + number("blob", path.read_bytes()) for path in sorted(folder.iterdir())]
    return number("tree", b"".join(rows)).hex()


class Agents:
    """A home folder with installed skills, and the programs that look after them."""

    def __init__(self, data):
        self.home, self.config, self.state = data / "home", data / "claude", data / "state"
        self.tools = Tools(data, bunx=RUNNER)
        self.rows, self.lock = [], {}
        (self.config / "skills").mkdir(parents=True)
        (self.state / "skills").mkdir(parents=True)
        self.env = {**self.tools.env, "TEZBAR_PORT_FIXTURE_HOME": str(self.home), "CLAUDE_CONFIG_DIR": str(self.config), "XDG_STATE_HOME": str(self.state)}
        self.write()

    def add(self, name, source, agents, managed=True):
        folder = self.home / ".agents" / "skills" / name
        folder.mkdir(parents=True)
        (folder / "SKILL.md").write_bytes(SKILL.encode())
        self.rows.append({"name": name, "path": str(folder), "agents": agents})
        if managed:
            self.lock[name] = {"source": source, "sourceType": "github", "sourceUrl": f"https://github.com/{source}.git", "skillPath": f"skills/{name}/SKILL.md",
                               "skillFolderHash": tree(folder), "installedAt": "2026-01-02T03:04:05Z", "updatedAt": "2026-02-03T03:04:05Z"}
        self.write()
        return folder

    def write(self):
        (self.tools.folder / "list.json").write_text(json.dumps(self.rows), encoding="utf-8")
        (self.state / "skills" / ".skill-lock.json").write_text(json.dumps({"version": 3, "skills": self.lock}), encoding="utf-8")


class Site:
    """skills.sh and GitHub."""

    def __init__(self):
        self.search, self.audits, self.sha, self.repo = 500, [{"provider": "Snyk", "slug": "snyk", "status": "pass"}], "0" * 40, 200

    def __call__(self, method, host, path, query, headers, body):
        if host == "skills.sh" and path == "/api/search":
            found = FOUND if "rev" in parse_qs(query)["q"][0] else {"skills": []}
            return (200, found) if self.search == 200 else (self.search, "no")
        if host == "skills.sh" and path.startswith("/api/v1/skills/audit/"):
            return 200, {"audits": self.audits}
        if host == "raw.githubusercontent.com":
            return (200, SKILL) if path == "/acme/kit/HEAD/skills/review/SKILL.md" else (404, "404")
        if host == "api.github.com" and "/git/trees/" in path:
            return 200, {"sha": "r", "tree": [{"path": "skills/review", "type": "tree", "sha": self.sha}]}
        if host == "api.github.com":
            return self.repo, {"stargazers_count": 1500, "pushed_at": "2020-01-01T00:00:00Z"}
        raise AssertionError(f"Unexpected request {host}{path}")


def test_skills_search_and_install(data):
    site, agents = Site(), Agents(data)
    with web(site) as (origin, seen):
        it, port = desk("skills", data, origin=origin, env=agents.env)
        with port:
            key, view = port.open("search-skills", preferences={"defaultAgents": "cursor", "disableSkillsCliTelemetry": True, "githubToken": "secret-token"})
            assert "at least 2" in empty(view)["description"] and not seen
            view = port.search(key, "review")
            assert "500" in empty(view)["description"] and prop(view, "__hasServerSearch"), view
            site.search = 200
            view = port.act(key, action(view, "Refresh"))
            assert titles(view) == ["Review", "Other Review"] and items(view)[0]["accessories"][-1]["text"] == "12.3K", view
            assert empty(port.search(key, "zzz"))["title"] == "No Results"
            view = port.search(key, "review")
            view = port.act(key, dropdown(view)["actionId"], value="other")
            assert titles(view) == ["Other Review"]
            view = port.act(key, dropdown(view)["actionId"], value="")
            port.act(key, action(view, "Copy Install Command", item(view, "Review")))
            assert it.copied == "npx skills add acme/kit@review"
            port.act(key, action(view, "Copy Skill Contents", item(view, "Review")))
            assert it.copied == SKILL
            port.act(key, action(view, "Copy Skill Contents", item(view, "Other Review")), error="could not be loaded")

            view = port.act(key, action(view, "View Details", item(view, "Review")))
            rows = labels(view["root"])
            assert "Text." in prop(view, "markdown") and rows["Description"] == "Проверяет код" and rows["Allowed Tools"] == "Bash, Read", rows
            assert rows["GitHub Stars"] == "1.5K" and rows["Snyk Audit"] == "Pass", rows
            site.repo = 403
            view = port.act(key, action(view, "Refresh"))
            assert "limits" in labels(view["root"])["GitHub Stars"]
            assert "secret-token" not in json.dumps(view)
            assert all("Authorization" not in call[4] for call in seen if call[1] != "api.github.com"), "The token goes only to GitHub's API"
            port.act(key, action(view, "Open on skills.sh"))
            assert it.opened == ["https://skills.sh/acme/kit/review"]

            view = port.act(key, action(view, "Install Skill"))
            boxes = {p["label"]: p for p in items(view, "Form.Checkbox")}
            assert boxes["Cursor"]["defaultValue"] is True and boxes["Codex"]["defaultValue"] is False
            submit = action(view, "Install Skill")
            port.act(key, submit, error="at least one agent")
            chosen = {boxes["Codex"]["id"]: True, boxes["Claude Code"]["id"]: True}
            it.agrees = False
            port.act(key, submit, **chosen)
            assert not [c for c in agents.tools.calls("bunx") if "add" in c] and it.asked[-1]["title"] == 'Install "Review"?', it.asked
            it.agrees, site.audits = True, [{"provider": "Snyk", "slug": "snyk", "status": "fail"}]
            (agents.tools.folder / "broken").write_text("")
            port.act(key, submit, error="no network", **chosen)
            assert "despite failed security audits" in it.asked[-1]["title"] and it.asked[-1]["buttons"][1] == "Install Anyway", it.asked[-1]
            (agents.tools.folder / "broken").unlink()
            view = port.act(key, submit, **chosen)
            call = agents.tools.calls("bunx")[-1]
            assert call == ["bunx", "--silent", "skills@latest", "add", "acme/kit@review", "-g", "-a", "claude-code", "codex", "-y"], call
            assert "installed" in said(view) and view["root"]["type"] == "Detail"


def test_skills_replacing(data):
    site, agents = Site(), Agents(data)
    site.search = 200
    agents.add("review", "acme/kit", ["Codex"])
    with web(site) as (origin, _):
        it, port = desk("skills", data, origin=origin, env=agents.env)
        with port:
            key, _ = port.open("search-skills")
            view = port.search(key, "review")
            tags = [row["accessories"][0].get("tag", {}).get("value") for row in items(view)]
            assert tags == ["Installed", "Other source"], tags
            view = port.act(key, action(view, "Replace Installed Skill", item(view, "Other Review")))
            assert descriptions(view)["Installed for"] == "Codex"
            port.act(key, action(view, "Replace Installed Skill"))
            assert agents.tools.calls("bunx")[-1][3:] == ["add", "other/x@review", "-g", "-a", "codex", "-y"], agents.tools.calls()


def test_skills_manage(data):
    site, agents = Site(), Agents(data)
    folder = agents.add("review", "acme/kit", ["Codex", "Claude Code", "Cursor"])
    agents.add("own", "", ["Cursor"], managed=False)
    with web(site) as (origin, _):
        it, port = desk("skills", data, origin=origin, env=agents.env, more={REVEAL: True})
        with port:
            key, view = port.open("manage-skills")
            assert titles(view, "List.Section") == ["Updates Available", "Local or from Elsewhere"], titles(view, "List.Section")
            review = item(view, "review")
            detail = next(n for n in nodes(view["root"]) if n["type"] == "List.Item.Detail")
            rows = labels(detail)
            assert rows["Source"] == "acme/kit" and rows["Installed"] == "Jan 2, 2026" and rows["Description"] == "Проверяет код", rows
            assert not offers(view, "Remove Skill", item(view, "own"))
            port.act(key, action(view, "Show in File Manager", review))
            port.act(key, action(view, "Copy Skill Contents", review))
            assert it.copied == SKILL and Path(port.calls[-2][1]["path"]) == folder
            site.sha = agents.lock["review"]["skillFolderHash"]
            view = port.act(key, action(view, "Refresh Installed Skills"))
            assert titles(view, "List.Section")[0] == "Installed by the Skills Program"
            view = port.act(key, dropdown(view)["actionId"], value="Codex")
            assert titles(view) == ["review"]
            view = port.act(key, dropdown(view)["actionId"], value="")

            # A changed file is a person's own work.
            (folder / "SKILL.md").write_bytes(SKILL.encode() + b"mine")
            form = port.act(key, action(view, "Remove Skill", item(view, "review")))
            assert [p["label"] for p in items(form, "Form.Checkbox")] == ["Codex", "Claude Code"], form
            port.act(key, action(form, "Remove Skill"), error="at least one agent")
            port.act(key, action(form, "Remove Skill"), error="has changed", **{"agent-0": True})
            assert not [c for c in agents.tools.calls("bunx") if "remove" in c]
            (folder / "SKILL.md").write_bytes(SKILL.encode())
            it.agrees = False
            port.act(key, action(form, "Remove Skill"), **{"agent-0": True})
            assert not [c for c in agents.tools.calls("bunx") if "remove" in c]
            it.agrees = True
            view = port.act(key, action(form, "Remove Skill"), **{"agent-0": True, "agent-1": True})
            removed = [c for c in agents.tools.calls("bunx") if "remove" in c]
            assert [c[3:] for c in removed] == [["remove", "review", "-g", "-a", "codex", "claude-code", "-y"]], removed
            assert empty(view)["title"] == "No Installed Skills" and "removed" in said(view)


def test_skills_without_the_program(data):
    with web(Site()) as (origin, _):
        it, port = desk("skills", data, origin=origin)
        with port:
            key, view = port.open("manage-skills")
            assert "Neither bunx nor npx" in empty(view)["description"], view
            port.act(key, action(view, "Open Settings"))
            _, view = port.open("manage-skills", preferences={"customNpxPath": str(data / "gone")})
            assert "Custom npx Path" in empty(view)["description"]
        # The chosen program is used, and what it says before the list does not matter.
        tools = Tools(data, mine="print('notice\\n[]')")
        name = "mine.cmd" if os.name == "nt" else "mine"
        it, port = desk("skills", data, origin=origin)
        with port:
            _, view = port.open("manage-skills", preferences={"customNpxPath": str(tools.folder / name)})
            assert empty(view)["title"] == "No Installed Skills" and tools.calls("mine")[0][1:] == ["-y", "skills@latest", "list", "-g", "--json"], view


PLUGINS = """
import os
state = os.path.join(os.path.dirname(os.path.abspath(__file__)), "disabled")
args = sys.argv[1:]
if args[1] == "disable":
    open(state, "w").close()
elif args[1] == "list":
    print(json.dumps([{"id": "fmt@market", "version": "1.2", "scope": "user", "enabled": not os.path.exists(state), "installPath": "/p/fmt"},
                      {"id": "team@market", "scope": "project", "projectPath": "/work/app", "enabled": True}]))
"""


def test_skills_plugins(data):
    tools = Tools(data, claude=PLUGINS)
    it, port = desk("skills", data, env=tools.env, more={REVEAL: True})
    with port:
        key, view = port.open("manage-plugins")
        assert titles(view) == ["fmt", "team", "The plugins of Codex could not be loaded"], view
        assert not offers(view, "Remove Plugin", item(view, "team"))
        shown = port.act(key, action(view, "View Plugin Details", item(view, "team")))
        assert "belongs to a project" in prop(shown, "markdown")
        view = port.act(key, prop(shown, "backActionId"))
        view = port.act(key, action(view, "Disable Plugin", item(view, "fmt")))
        assert "disabled" in said(view) and offers(view, "Enable Plugin", item(view, "fmt"))
        assert ["claude", "plugin", "disable", "fmt@market", "--scope", "user", "--json"] in tools.calls("claude")
        it.agrees = False
        port.act(key, action(view, "Remove Plugin", item(view, "fmt")))
        assert "uninstall" not in str(tools.calls())
        it.agrees = True
        view = port.act(key, action(view, "Remove Plugin", item(view, "fmt")))
        assert ["claude", "plugin", "uninstall", "fmt@market", "--scope", "user", "--keep-data", "--json"] in tools.calls("claude")
        tools.put("codex", "print(json.dumps({'installed': [{'pluginId': 'c@m', 'name': 'Cee', 'enabled': True}]}))")
        view = port.act(key, action(view, "Refresh Plugins"))
        view = port.act(key, dropdown(view)["actionId"], value="Codex")
        assert titles(view) == ["Cee"], view


def test_skills_inspect_package(data):
    package = data / "home" / "review"
    package.mkdir(parents=True)
    # The standard wants the tools as one text.
    (package / "SKILL.md").write_text(SKILL.replace("[Bash, Read]", "Bash Read"), encoding="utf-8")
    it, port = desk("skills", data, env={"TEZBAR_PORT_FIXTURE_HOME": str(data / "home")})
    with port:
        key, view = port.open("inspect-agent-package")
        view = port.act(key, action(view, "Inspect Package"), path="~/review")
        assert "# review" in prop(view, "markdown") and "**Check:** Passed" in prop(view, "markdown"), prop(view, "markdown")
        port.act(key, action(view, "Copy Package Path"))
        assert Path(it.copied).name == "review"
        (package / "SKILL.md").write_text("no head", encoding="utf-8")
        view = port.act(key, action(view, "Inspect Again"))
        assert "Problems found" in prop(view, "markdown"), prop(view, "markdown")
        (package / "SKILL.md").write_text(SKILL, encoding="utf-8")
        assert "must be text" in prop(port.refresh(key), "markdown")
        view = port.act(key, prop(view, "backActionId"))
        assert field(view, "path")["defaultValue"] == "~/review"
        view = port.act(key, action(view, "Inspect Package"), path=str(data / "gone"))
        assert "could not be inspected" in prop(view, "markdown")


if __name__ == "__main__":
    run(globals())
