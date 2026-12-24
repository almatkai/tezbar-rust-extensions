"""Protocol tests for the code-snippets lane. Run through tools/verify.py."""
import gzip
import io
import json
from pathlib import Path
import sys
import tarfile

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, run, titles, web  # noqa: E402

BINS = sys.argv[1]


def port(slug, data, effects=None, origin=None):
    return Port(BINS, LANE, slug, data, effects, origin)


def host(clipboard="", selection=None, confirm=True):
    """Synthetic host effects around one text. Tests may change the box while they run."""
    box = {"clipboard": clipboard, "selection": selection, "pasted": [], "visible": True, "confirm": confirm, "opened": []}

    def write(params):
        box["clipboard"] = params["text"]
        return True

    def paste(params):
        box["pasted"].append(params["text"])
        return True

    def select(_):
        assert not box["visible"], "The selection can only be read while the window is hidden"
        return RuntimeError("Nothing is selected") if box["selection"] is None else box["selection"]

    def show(params):
        box["visible"] = params["visible"]
        return True

    def read(_):
        return RuntimeError("busy") if box["clipboard"] is None else box["clipboard"]

    def open_(params):
        box["opened"].append(params)
        return True

    return box, {"host.clipboard.read": read, "host.clipboard.write": write, "host.clipboard.pasteText": paste,
                 "host.selection.read": select, "host.window.visibility": show, "host.settings.open": True,
                 "host.shell.open": open_, "host.dialog.confirm": lambda _: {"response": int(box["confirm"])}}


def fields(view):
    """The fields of a form by id."""
    kinds = ["Form.TextArea", "Form.TextField", "Form.Dropdown", "Form.Checkbox", "Form.TagPicker"]
    return {field["id"]: field for kind in kinds for field in items(view, kind)}


def notes(view):
    return {note["title"]: note["text"] for note in items(view, "Form.Description")}


def markdown(view):
    return view["root"]["props"]["markdown"]


def row(view, title):
    return next(item for item in items(view) if item["title"] == title)


def notice(reply):
    return " ".join(effect["title"] for effect in reply["effects"])


def value(item):
    return item["accessories"][0]["text"]


def empty(view):
    return items(view, "List.EmptyView")[0]


# 1 LOC

def snippet(title, category, code):
    return f"---\ntitle: '{title}'\ncategory: {category}\n---\n\n{code}\n"


def archive(files):
    out = io.BytesIO()
    with tarfile.open(fileobj=out, mode="w") as tar:
        for name, text in files.items():
            info = tarfile.TarInfo(name)
            info.size = len(text.encode())
            tar.addfile(info, io.BytesIO(text.encode()))
    return gzip.compress(out.getvalue())


SNIPPETS = archive({
    "phuocng-1loc-abc/README.md": "# no snippet",
    "phuocng-1loc-abc/contents/swap-two.mdx": snippet("Swap *two* variables", "Misc", "```js\n[a, b] = [b, a];\n```"),
    "phuocng-1loc-abc/contents/is-odd.mdx": snippet("Check if a number is odd 👋", "Math",
                                                    "**JavaScript version**\n\n```js\nconst odd = (n) => n % 2 !== 0;\n```\n\n"
                                                    "**TypeScript version**\n\n```ts\nconst odd = (n: number) => n % 2 !== 0;\n```"),
})


def test_1loc_recovers_after_failures_and_keeps_a_copy(data):
    answers = [(401, "{}"), (403, "{}"), (429, "x"), (404, "{}"), (500, "x"), (200, "not an archive"), (200, b""),
               (200, archive({"x/README.md": "x"})), (302, "", {"Location": "/codeload.github.com/phuocng/1loc/legacy.tar.gz/master"}),
               (200, SNIPPETS), (500, "x")]
    box, effects = host()
    with web(lambda *_: answers.pop(0)) as (origin, seen), port("1loc", data, effects, origin) as app:
        token = {"personalAccessToken": "github_pat_synthetic"}
        session, view = app.open("index", preferences=token)
        reasons = []
        for _ in range(8):
            assert titles(view) == [] and empty(view)["title"] == "Could not load the snippets"
            reasons.append(empty(view)["description"])
            assert "synthetic" not in json.dumps(view)
            view = app.act(session, action(view, "Refresh"))
        assert "rejected" in reasons[0] and "limit" in reasons[1] and "limit" in reasons[2] and all(reasons), reasons
        assert titles(view) == ["Check if a number is odd 👋", "Swap *two* variables"], titles(view)
        assert seen[0][1:3] == ("api.github.com", "/repos/phuocng/1loc/tarball/master")
        assert {name.lower(): text for name, text in seen[0][4].items()}["authorization"] == "token github_pat_synthetic"
        assert seen[9][1] == "codeload.github.com"
        odd = items(view)[0]
        app.act(session, action(view, "Copy JavaScript", odd))
        assert box["clipboard"] == "const odd = (n) => n % 2 !== 0;"
        app.act(session, action(view, "Paste TypeScript", odd))
        assert box["pasted"] == ["const odd = (n: number) => n % 2 !== 0;"]
        app.act(session, action(view, "Open on GitHub", odd))
        assert "phuocng/1loc/blob/master/contents/is-odd.mdx" in json.dumps(box["opened"])
        detail = items(view, "List.Item.Detail")
        assert len(detail) == 2 and "Swap \\*two\\* variables" in detail[1]["markdown"] and "```js" in detail[1]["markdown"]
        app.open("index")
        assert len(seen) == 10, "The saved copy is used for a day"
        reply = app.act(session, action(view, "Refresh Snippets"))
        assert "saved copy" in notice(reply) and len(titles(reply)) == 2
        assert "synthetic" not in "".join(p.read_text(encoding="utf-8") for p in data.rglob("*") if p.is_file())


def test_1loc_opens_help_and_settings(data):
    box, effects = host()
    with web(lambda *_: (503, "x")) as (origin, _), port("1loc", data, effects, origin) as app:
        session, view = app.open("index", preferences={"personalAccessToken": "bad token"})
        assert "characters" in empty(view)["description"]
        app.act(session, action(view, "Open Settings"))
        app.act(session, action(view, "How to Create a Token"))
        assert "docs.github.com" in json.dumps(box["opened"])


# Array This

def test_array_this_creates_copies_and_remembers(data):
    box, effects = host()
    with port("array-this", data, effects) as app:
        session, view = app.open("index")
        start = {"output": "", "quoteStyle": "single", "separator": "\n", "clipboard": False, "brackeys": False}
        create = action(view, "Create Array")
        reply = app.act(session, create, **start, input=" \n ")
        assert "at least one" in fields(reply)["input"]["error"]
        view = app.act(session, action(reply, "Create Array"), **start, input="один\n\nit's 👋\n")
        assert fields(view)["output"]["value"] == r"'один', 'it\'s 👋'" and box["clipboard"] == ""
        app.act(session, action(view, "Copy Output"), **{**start, "input": "x", "output": "edited"})
        assert box["clipboard"] == "edited"
        chosen = {"output": "", "quoteStyle": "double", "separator": ",", "clipboard": True, "brackeys": True, "input": "a, b"}
        reply = app.act(session, action(view, "Create Array"), **chosen)
        assert box["clipboard"] == '["a", "b"]' and "Copied" in notice(reply)
        _, view = app.open("index")
        assert [fields(view)[name]["value"] for name in ("quoteStyle", "separator", "clipboard", "brackeys", "input")] == ["double", ",", True, True, ""]


# Binary Tools

def test_bintools_calculates_while_typing(data):
    box, effects = host()
    with port("bintools", data, effects) as app:
        session, view = app.open("index")
        assert titles(view) == [] and empty(view)["title"] == "Enter a Calculation"
        view = app.search(session, "0b0101 + 0xff")
        assert value(row(view, "Decimal Representation")) == "260", items(view)
        app.act(session, action(view, "Copy to Clipboard", row(view, "Hexadecimal Representation")))
        assert box["clipboard"].lower().endswith("104"), box
        app.act(session, action(view, "Paste", row(view, "Decimal Representation")))
        assert box["pasted"] == ["260"]
        view = app.search(session, "10.625")
        assert value(row(view, "Exponent")) == "130"
        assert value(row(view, "Mantissa")) == "01010100000000000000000"
        for wrong in ["1/0", "привет", "((((", "0b12", "9" * 5000, "(" * 3000 + "1"]:
            view = app.search(session, wrong)
            assert titles(view) == [] and empty(view)["title"], wrong


# CIDR Conversion

def test_cidr_to_ip_range(data):
    box, effects = host()
    with port("cidr", data, effects) as app:
        session, view = app.open("cidr-to-ip-range", arguments={"cidrStr": "192.168.1.77/24"})
        assert view["root"]["props"]["searchText"] == "192.168.1.77/24"
        assert row(view, "First IP")["subtitle"] == "192.168.1.0" and row(view, "Last IP")["subtitle"] == "192.168.1.255"
        app.act(session, action(view, "Copy Netmask"))
        assert box["clipboard"] == "255.255.255.0"
        app.act(session, action(view, "Copy All Info", items(view)[0]))
        assert json.loads(box["clipboard"])["totalHost"] == 256
        view = app.search(session, "10.0.0.0/33")
        assert "between 0 and 32" in empty(view)["description"] and "searchText" not in view["root"]["props"]
        view = app.search(session, "0.0.0.0/0")
        assert row(view, "Total Addresses")["subtitle"] == "4294967296"
        _, view = app.open("cidr-to-ip-range")
        assert empty(view)["title"] == "Enter a CIDR Block"


def test_ip_range_to_cidr(data):
    box, effects = host()
    with port("cidr", data, effects) as app:
        session, view = app.open("ip-range-to-cidr")
        view = app.act(session, action(view, "Calculate"), beginIPField="10.0.0.300", endIPField="")
        assert fields(view)["beginIPField"]["error"] and fields(view)["endIPField"]["error"]
        view = app.act(session, action(view, "Calculate"), beginIPField="10.0.0.9", endIPField="10.0.0.1")
        assert "before the first" in fields(view)["endIPField"]["error"]
        view = app.act(session, action(view, "Calculate"), beginIPField="10.0.0.1", endIPField=" 10.0.0.4 ")
        assert "3 blocks" in markdown(view)
        app.act(session, action(view, "Copy Result"))
        assert box["clipboard"] == "10.0.0.1/32\n10.0.0.2/31\n10.0.0.4/32"
        view = app.act(session, view["root"]["props"]["backActionId"])
        assert fields(view)["beginIPField"]["value"] == "10.0.0.1"


# CodeBlocks

def test_codeblocks_sets_the_language(data):
    box, effects = host("copied\n~~~\nx\n~~~", selection="```\nпривет\n```\n\n```py\nb\n```")
    with port("codeblocks", data, effects) as app:
        session, view = app.open("index")
        assert box["visible"] and items(view)[0]["subtitle"] == "2 code blocks from the selection"
        view = app.search(session, "ts")
        app.act(session, action(view, "Paste with New Language"))
        assert box["pasted"] == ["```ts\nпривет\n```\n\n```ts\nb\n```"]
        box["selection"] = None
        view = app.act(session, action(view, "Read Text Again"))
        app.act(session, action(view, "Copy with New Language"))
        assert box["clipboard"] == "copied\n~~~ts\nx\n~~~"
        box["clipboard"] = None
        session, view = app.open("index")
        assert empty(view)["title"] == "No code blocks found"
        box["selection"] = "```\na\n```"
        view = app.act(session, action(view, "Try Again"))
        assert titles(view) == ["Remove the Language"]


# CommitLint

def test_commitlint_builds_a_message(data):
    box, effects = host()
    with port("commitlint", data, effects) as app:
        session, view = app.open("index")
        assert len(items(view, "Form.Dropdown.Item")) == 10
        sent = {"type": "fix", "scope": "", "subject": " ", "body": "", "footer": ""}
        view = app.act(session, action(view, "Copy to Clipboard"), **sent)
        assert fields(view)["subject"]["error"] and fields(view)["type"]["value"] == "fix" and box["clipboard"] == ""
        app.act(session, action(view, "Copy to Clipboard"),
                **{**sent, "scope": "api", "subject": "почини 👋", "body": "why\n\nhow", "footer": "Refs: #1"})
        assert box["clipboard"] == "fix(api): почини 👋\n\nwhy\n\nhow\n\nRefs: #1"
        effects["host.clipboard.write"] = False
        app.act(session, action(view, "Copy to Clipboard"), error="could not write", **{**sent, "subject": "x"})


# Conventional Commits

def test_conventional_commits_pastes_a_prefix(data):
    box, effects = host()
    with port("conventional-commits", data, effects) as app:
        session, view = app.open("index")
        assert len(titles(view)) == 11
        app.act(session, action(view, "Paste Prefix", row(view, "Bug Fix")))
        app.act(session, action(view, "Copy Prefix", row(view, "Feature")))
        assert box["pasted"] == ["fix: "] and box["clipboard"] == "feat: "


def test_conventional_commits_explains_the_structure(data):
    box, effects = host()
    with port("conventional-commits", data, effects) as app:
        session, view = app.open("commit-message-structure")
        assert "BREAKING CHANGE" in markdown(view)
        app.act(session, action(view, "Copy Template"))
        app.act(session, action(view, "Open Specification"))
        assert box["clipboard"].startswith("<type>(<scope>)") and "conventionalcommits.org" in json.dumps(box["opened"])


# Percentage Calculator

def test_percentage_calculator(data):
    box, effects = host()
    with port("percentage-calculator", data, effects) as app:
        session, view = app.open("percentage-calculator", arguments={"value1": "15", "value2": "1,240"})
        assert value(row(view, "15% of 1240")) == "186.00", items(view)
        app.act(session, action(view, "Copy Result", items(view)[0]))
        assert box["clipboard"] == "186.00"
        app.act(session, action(view, "Copy All Results"))
        assert box["clipboard"].count("\n") == 6
        _, view = app.open("percentage-calculator", arguments={"value1": "0", "value2": "5"})
        assert "Not defined" in value(row(view, "From 0 to 5"))
        _, view = app.open("percentage-calculator", arguments={"value1": "пять", "value2": ""})
        assert empty(view)["title"] == "Two numbers are needed"


# RegEx REPL

def test_regex_repl_shows_matches_while_typing(data):
    box, effects = host()
    with port("regex-repl", data, effects) as app:
        session, view = app.open("create-and-test-regex")
        assert fields(view)["pattern"]["value"] == r"([A-Z])\w+" and fields(view)["flags"]["value"] == ["g"]
        app.act(session, "details", pattern="a", flags=["g"], text="", error="text to search in")
        view = app.act(session, "text", value="Bob и Ann 👋")
        assert notes(view) == {"Found": "2 matches", "Preview": "«Bob» и «Ann» 👋"} and "value" not in fields(view)["text"]
        view = app.act(session, "flags", value=[])
        assert notes(view)["Found"] == "1 match"
        view = app.act(session, "pattern", value="(a")
        assert "Not a valid expression" in fields(view)["pattern"]["error"] and notes(view) == {}
        app.act(session, "details", pattern="(a", flags=[], text="x", error="Not a valid expression")
        app.act(session, "text", value="a" * 40 + "!")
        view = app.act(session, "pattern", value="^(a+)+$")
        assert "too long" in fields(view)["pattern"]["error"], "An endless search is stopped"
        view = app.act(session, "text", value="x" * 200_001)
        assert "Too long" in fields(view)["pattern"]["error"]
        view = app.act(session, "details", pattern="b/*", flags=["g", "i"], text="*a*\nB/ `b`")
        assert "\\*a\\*\n\n`B/` \\``b`\\`" in markdown(view) and "1. `B/`\n2. `b`" in markdown(view), markdown(view)
        labels = {label["title"]: label["text"] for label in items(view, "Detail.Metadata.Label")}
        assert labels["Raw"] == r"/b\/*/gi" and labels["No. of matches"] == "2"
        app.act(session, action(view, "Copy Expression"))
        assert box["clipboard"] == r"/b\/*/gi"
        view = app.act(session, view["root"]["props"]["backActionId"])
        assert fields(view)["text"]["value"] == "*a*\nB/ `b`" and fields(view)["pattern"]["value"] == "b/*"


def test_regex_repl_keeps_a_history(data):
    box, effects = host(confirm=False)
    with port("regex-repl", data, effects) as app:
        session, view = app.open("create-and-test-regex")
        assert "already empty" in notice(app.act(session, "clear"))
        view = app.act(session, "history")
        assert empty(view)["title"] == "No Expressions Yet"
        app.act(session, view["root"]["props"]["backActionId"])
        app.act(session, "save", pattern="", flags=[], text="", error="Enter an expression")
        app.act(session, "save", pattern="one", flags=["g"], text="")
        app.act(session, "save", pattern="два", flags=["i"], text="")
        app.act(session, "save", pattern="one", flags=["g"], text="")
        view = app.act(session, "history")
        assert titles(view) == ["/one/g", "/два/i"], view
        view = app.act(session, action(view, "Pin", row(view, "/два/i")))
        assert titles(view) == ["/два/i", "/one/g"] and titles(view, "List.Section") == ["Pinned", "History"], view
        app.act(session, action(view, "Delete", row(view, "/one/g")))
        view = app.act(session, "stale")
        assert len(titles(view)) == 2, "Nothing is deleted without a confirmation"
        view = app.act(session, action(view, "Use This Expression", row(view, "/два/i")))
        assert fields(view)["pattern"]["value"] == "два" and fields(view)["flags"]["value"] == ["i"]
        app.act(session, "clear")
        box["confirm"] = True
        view = app.act(session, "history")
        view = app.act(session, action(view, "Delete", row(view, "/one/g")))
        assert titles(view) == ["/два/i"], view
        _, view = app.open("create-and-test-regex", preferences={"use-last-used-pattern": True})
        assert fields(view)["pattern"]["value"] == "два"
        session, _ = app.open("create-and-test-regex")
        assert "cleared" in notice(app.act(session, "clear"))
        assert empty(app.act(session, "history"))["title"] == "No Expressions Yet"


def test_regex_repl_has_a_reference(data):
    box, effects = host()
    with port("regex-repl", data, effects) as app:
        session, _ = app.open("create-and-test-regex")
        view = app.act(session, "reference", pattern="typed", flags=[], text="t")
        assert len(titles(view)) >= 24
        view = app.act(session, action(view, "Copy to Clipboard", row(view, r"\d")))
        assert box["clipboard"] == r"\d" and fields(view)["pattern"]["value"] == "typed"
        app.act(session, "settings")
        assert app.calls[-1][0] == "host.settings.open"


# Slugify

def test_slugify_compares_slugs(data):
    box, effects = host("Copied Text", selection="Привет, _Мир_ 👋")
    with port("slugify", data, effects) as app:
        session, view = app.open("index")
        assert box["visible"] and titles(view) == ["privet-mir", "Privet-Mir", "privet_mir", "Privet_Mir"], titles(view)
        app.act(session, action(view, "Copy to Clipboard", items(view)[0]))
        app.act(session, action(view, "Paste", items(view)[3]))
        assert box["clipboard"] == "privet-mir" and box["pasted"] == ["Privet_Mir"]
        modes = view["root"]["props"]["searchBarAccessory"]["props"]
        view = app.act(session, modes["actionId"], value="0")
        assert titles(view)[0] == "privet-_mir_"
        view = app.search(session, "Typed Text!")
        assert titles(view)[0] == "typed-text!"
        view = app.search(session, "👋")
        assert empty(view)["title"] == "Nothing Is Left"
        box["selection"], box["clipboard"] = None, None
        _, view = app.open("index")
        assert empty(view)["title"] == "Nothing to Slugify"


def test_slugify_replaces_the_clipboard(data):
    box, effects = host("Crème Brûlée (v2.0)!")
    with port("slugify", data, effects) as app:
        _, reply = app.open("slugify")
        assert box["clipboard"] == "creme-brulee-v20" and "creme-brulee-v20" in json.dumps(reply)
        box["clipboard"] = "A (b)!"
        app.open("slugify", arguments={"strict": "0"})
        assert box["clipboard"] == "a-(b)!"
        box["clipboard"] = "👋"
        app.open("slugify", error="was not changed")
        assert box["clipboard"] == "👋"
        box["clipboard"] = " "
        app.open("slugify", error="no text on the clipboard")
        box["clipboard"] = None
        app.open("slugify", error="could not read")


# Format SQL

def test_format_clipboard(data):
    box, effects = host("select a from t;")
    with port("sql-format", data, effects) as app:
        _, reply = app.open("formatClipboard")
        assert box["clipboard"] == "select\n  a\nfrom\n  t;" and "copied" in json.dumps(reply)
        box["clipboard"] = "select 'Привет 👋' from [a b]"
        chosen = {"autoPaste": True, "tabWidth": "4", "keywordCase": "upper", "language": "transactsql"}
        app.open("formatClipboard", preferences=chosen)
        assert box["pasted"] == ["SELECT\n    'Привет 👋'\nFROM\n    [a b]"] and box["clipboard"].startswith("select")
        for text, error in [("", "no SQL"), ("just words", "does not look like SQL"), ("select (1", "is not closed"),
                            ("select 'x", "has no end"), ("select 1," * 40_000, "too long"), (None, "could not read")]:
            box["clipboard"] = text
            app.open("formatClipboard", error=error)
            assert box["clipboard"] == text


def test_format_selection(data):
    box, effects = host("kept", selection="select 1")
    with port("sql-format", data, effects) as app:
        app.open("formatSelection")
        assert box["clipboard"] == "select\n  1" and not box["visible"]
        box["visible"], box["clipboard"] = True, "kept"
        app.open("formatSelection", preferences={"autoPaste": True, "tabWidth": "tab"})
        assert box["pasted"] == ["select\n        1"] and box["clipboard"] == "kept"
        box["selection"] = None
        app.open("formatSelection", error="Select some SQL")


def test_format_sql_form(data):
    box, effects = host()
    with port("sql-format", data, effects) as app:
        session, view = app.open("index")
        view = app.act(session, action(view, "Format and Copy"), input="")
        assert fields(view)["input"]["error"] == "There is no SQL to format"
        reply = app.act(session, action(view, "Format and Copy"), input="select 1")
        assert box["clipboard"] == "select\n  1" and "copied" in notice(reply)
        view = app.act(session, action(view, "View Result"), input="select '```' from t")
        assert markdown(view) == "````sql\nselect\n  '```'\nfrom\n  t\n````"
        app.act(session, action(view, "Paste to App"))
        assert box["pasted"] == ["select\n  '```'\nfrom\n  t"]
        view = app.act(session, view["root"]["props"]["backActionId"])
        assert fields(view)["input"]["value"] == "select '```' from t"


def test_format_selection_and_preview(data):
    box, effects = host(selection="select 1")
    with port("sql-format", data, effects) as app:
        session, view = app.open("formatSelectionAndPreview", preferences={"autoPaste": True})
        assert box["visible"] and "select\n  1" in markdown(view) and view["actions"][0]["title"] == "Copy"
        first = view["root"]["props"]["actionIds"][0]
        app.act(session, first)
        assert box["pasted"] == ["select\n  1"]
        box["selection"] = None
        session, view = app.open("formatSelectionAndPreview")
        assert "Select some SQL" in markdown(view) and box["visible"]
        box["selection"] = "select 2"
        view = app.act(session, action(view, "Read the Selection Again"))
        app.act(session, action(view, "Copy"))
        assert box["clipboard"] == "select\n  2"


# Table Converter

def test_table_converter_converts_while_typing(data):
    box, effects = host('[{"имя": "Ann | 👋", "n": 1.50}]')
    with port("table-converter", data, effects) as app:
        session, view = app.open("universal-table-converter")
        assert fields(view)["input"]["value"] == box["clipboard"] and notes(view)["Detected"] == "JSON"
        assert fields(view)["output"]["value"] == "| имя | n |\n| --- | --- |\n| Ann \\| 👋 | 1.50 |"
        view = app.act(session, "input", value="| a | b |\n|---|---|\n| 1 | 2 |")
        assert fields(view)["targetFormat"]["value"] == "csv" and fields(view)["output"]["value"] == "a,b\n1,2"
        assert "value" not in fields(view)["input"], "Typing must not be overwritten"
        view = app.act(session, "targetFormat", value="html")
        assert "<th>a</th>" in fields(view)["output"]["value"]
        view = app.act(session, "input", value="a\tb\n1\t")
        assert fields(view)["targetFormat"]["value"] == "html" and notes(view)["Detected"] == "Excel (Tab)"
        view = app.act(session, "targetFormat", value="csv")
        view = app.act(session, "header", value=False)
        sent = {name: field["value"] for name, field in fields(view).items() if "value" in field}
        app.act(session, action(view, "Copy Output"), **{**sent, "input": "a\tb\n1\t"})
        assert box["clipboard"] == "a,b\n1,"
        app.act(session, action(view, "Paste to App"), **{**sent, "input": "a\tb\n1\t", "output": "edited"})
        assert box["pasted"] == ["edited"]


def test_table_converter_explains_bad_input(data):
    box, effects = host(None)
    with port("table-converter", data, effects) as app:
        session, view = app.open("universal-table-converter")
        assert fields(view)["input"]["value"] == "" and "Not Converted" not in notes(view)
        app.act(session, action(view, "Copy Output"), input="", error="no output yet")
        app.act(session, "inputFormat", value="json")
        view = app.act(session, "input", value='[{"a": ]')
        assert "not valid JSON" in notes(view)["Not Converted"] and "output" not in fields(view)
        view = app.act(session, "input", value="x" * 300_001)
        assert "too long" in notes(view)["Not Converted"]
        box["clipboard"] = "x" * 300_001
        _, view = app.open("universal-table-converter")
        assert "too long" in notice(view) and fields(view)["input"]["value"] == ""


# Typescript Mock Generator

def test_typescript_mock_generator_recovers_after_failures(data):
    good = [{"name": "User", "data": [{"id": 1, "name": "Имя"}]}]
    answers = [(500, "x"), (404, "x"), (429, "x"), (503, "x"), (200, "not json"), (200, ""), (200, []), (200, good), (200, good)]
    box, effects = host()
    with web(lambda *_: answers.pop(0)) as (origin, seen), port("typescript-mock-generator", data, effects, origin) as app:
        session, view = app.open("index")
        for sent, field in [({"input": "", "rows": "2"}, "input"), ({"input": "type A = 1", "rows": "2"}, "input"),
                            ({"input": "interface A {}", "rows": "0"}, "rows"), ({"input": "interface A {}", "rows": "x"}, "rows")]:
            view = app.act(session, action(view, "Generate Mock Data"), **sent)
            assert fields(view)[field]["error"], sent
        assert seen == []
        sent = {"input": "interface User { id: number }", "rows": "2"}
        for error in ["could not read", "could not find", "", "", "", "", "could not read"]:
            reply = app.act(session, action(view, "Generate Mock Data"), **sent)
            assert notice(reply), reply
            assert error in json.dumps(reply), (error, reply)
        view = app.act(session, action(view, "Generate Mock Data"), **sent)
        assert json.loads(fields(view)["result"]["value"]) == good
        assert seen[-1][1:3] == ("ts-faker.vercel.app", "/api/generateFakeData")
        assert json.loads(seen[-1][5]) == {"scale": "2", "value": sent["input"], "numberMax": 1500}
        app.act(session, action(view, "Copy Mock Data"))
        assert json.loads(box["clipboard"]) == good
        view = app.act(session, action(view, "Reset Form"), **sent)
        assert fields(view)["input"]["value"] == "" and "result" not in fields(view)


if __name__ == "__main__":
    run(globals())
