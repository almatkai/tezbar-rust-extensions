"""Protocol tests for the text-tools lane. Run through tools/verify.py."""
from datetime import datetime
from pathlib import Path
import re
import sys
from urllib.parse import parse_qs

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, run, titles, web  # noqa: E402

BINS = sys.argv[1]
JOINER = "\u2060"
READ, WRITE = "host.clipboard.read", "host.clipboard.write"
PASTE, PASTE_TEXT = "host.clipboard.paste", "host.clipboard.pasteText"


def row(view, title):
    return next(item for item in items(view) if item["title"] == title)


def field(view, name):
    for kind in ("Form.TextArea", "Form.TextField", "Form.DatePicker"):
        for props in items(view, kind):
            if props["id"] == name:
                return props
    raise AssertionError(name)


def pick(port, session, view, tool, title):
    return port.act(session, action(view, title, row(view, tool)))


def writes(port):
    return [params["text"] for method, params in port.calls if method == WRITE]


# ToolBox

def test_toolbox_lists_every_tool(data):
    with Port(BINS, LANE, "toolbox", data) as port:
        _, view = port.open("index")
        sections = {s["props"]["title"]: len(s["children"]) for s in view["root"]["children"]}
        assert sections == {"Case": 6, "Convert": 6, "Date": 4, "Format": 10, "Html": 7, "Number": 1, "String": 8}, sections
        assert view["refreshMs"] is None
        labels = {a["id"]: a["title"] for a in view["actions"]}
        first = {i["title"]: labels[i["actionIds"][0]] for i in items(view)}
        assert first["Camel Case"] == "Type Text" and first["Format SQL"] == "Open Editor", first
        assert len(row(view, "Random Number")["actionIds"]) == 2


def test_toolbox_runs_while_typing_and_copies(data):
    with Port(BINS, LANE, "toolbox", data, {WRITE: True}) as port:
        session, view = port.open("index")
        view = pick(port, session, view, "Snake Case", "Type Text")
        query = field(view, "query")
        assert query["value"] == "" and view["root"]["type"] == "Form"
        for text, expected in (("someV", "some_v"), ("someValue Я", "some_value_я")):
            # The same id must work for each keystroke, also before the last reply arrives.
            view = port.act(session, query["actionId"], value=text)
            assert field(view, "result")["value"] == expected
            assert "value" not in field(view, "query"), "the reply must not overwrite newer typing"
        reply = port.act(session, action(view, "Copy Result"), query="someValue Я", result="edited")
        assert reply["mode"] == "no-view", reply
        port.act(session, action(view, "Copy Input"), query="someValue Я", result="")
        port.act(session, action(view, "Copy Result"), query="newer Text", result="")
        assert writes(port) == ["some_value_я", "someValue Я", "newer_text"], port.calls
        view = port.act(session, view["root"]["props"]["backActionId"])
        assert "Snake Case" in titles(view)


def test_toolbox_reports_invalid_input_and_copies_nothing(data):
    with Port(BINS, LANE, "toolbox", data) as port:
        session, view = port.open("index")
        view = pick(port, session, view, "Format JSON", "Open Editor")
        view = port.act(session, field(view, "query")["actionId"], value='{"a":1,}')
        assert "Invalid JSON" in field(view, "query")["error"] and field(view, "result")["value"] == "", view
        view = port.act(session, action(view, "Copy Result"), query='{"a":1,}', result="")
        assert view["effects"][0]["style"] == "failure" and "Invalid JSON" in view["effects"][0]["title"]
        view = port.act(session, field(view, "query")["actionId"], value='{"a": "b  c"}')
        assert "error" not in field(view, "query") and field(view, "result")["value"] == '{\n  "a": "b  c"\n}'
        view = port.act(session, field(view, "query")["actionId"], value="")
        assert "error" not in field(view, "query") and field(view, "result")["value"] == ""
        view = port.act(session, action(view, "Copy Input"), query="", result="")
        assert view["effects"][0]["title"] == "There is nothing to copy"
        assert port.calls == []


def test_toolbox_converts_the_clipboard(data):
    clips = iter(["select 'a  b' from t", {"text": "SELECT  1"}])
    with Port(BINS, LANE, "toolbox", data, {READ: lambda _: next(clips), WRITE: {"ok": True}}) as port:
        session, view = port.open("index")
        reply = pick(port, session, view, "Format SQL", "Convert Clipboard")
        assert reply["mode"] == "no-view", reply
        assert pick(port, session, view, "Minify SQL", "Convert Clipboard")["mode"] == "no-view"
        assert writes(port) == ["SELECT\n  'a  b'\nFROM\n  t", "SELECT 1"], port.calls


def test_toolbox_leaves_the_clipboard_alone_without_a_result(data):
    clips = iter(["", None, "   \n", "abc", "select 'open"])
    with Port(BINS, LANE, "toolbox", data, {READ: lambda _: next(clips)}) as port:
        for tool, message in (("Trim", "no text"), ("Trim", "no text"), ("Trim", "nothing to convert"),
                              ("Lower Case", "not changed"), ("Format SQL", "not closed")):
            session, view = port.open("index")
            reply = pick(port, session, view, tool, "Convert Clipboard")
            said = reply["message"] if reply["mode"] == "no-view" else reply["effects"][0]["title"]
            assert message in said, (tool, said)
        # The text that failed is ready to be corrected.
        assert field(reply, "query")["value"] == "select 'open"
        assert "not closed" in field(reply, "query")["error"]
        assert {method for method, _ in port.calls} == {READ}


def test_toolbox_clipboard_failures_are_shown(data):
    with Port(BINS, LANE, "toolbox", data, {READ: "abc", WRITE: RuntimeError("clipboard busy")}) as port:
        session, view = port.open("index")
        port.act(session, action(view, "Convert Clipboard", row(view, "Upper Case")), error="clipboard busy")


def test_toolbox_follows_the_after_copy_preference(data):
    effects = {READ: "ab", WRITE: True, "host.navigation.popToRoot": True}
    with Port(BINS, LANE, "toolbox", data, effects) as port:
        session, view = port.open("index", preferences={"copy": "back"})
        view = pick(port, session, view, "Upper Case", "Type Text")
        view = port.act(session, action(view, "Copy Result"), query="x", result="")
        assert "Upper Case" in titles(view) and view["effects"][0]["title"] == "Copied the result", view
        session, view = port.open("index", preferences={"copy": "exit"})
        assert pick(port, session, view, "Upper Case", "Convert Clipboard")["mode"] == "no-view"
        assert port.calls[-1] == ("host.navigation.popToRoot", {"sessionId": session, "clearSearch": True}), port.calls
        assert writes(port) == ["X", "AB"]


def test_toolbox_random_number_copies_the_number_on_screen(data):
    with Port(BINS, LANE, "toolbox", data, {WRITE: True}) as port:
        session, view = port.open("index")
        view = pick(port, session, view, "Random Number", "Type Text")
        view = port.act(session, field(view, "query")["actionId"], value="1,1000000000")
        first = field(view, "result")["value"]
        port.act(session, action(view, "Copy Result"), query="1,1000000000", result=first)
        view = port.act(session, action(view, "Pick Another Number"), query="1,1000000000", result=first)
        assert 1 <= int(first) <= 10**9 and field(view, "result")["value"] != first
        assert writes(port) == [first]


def test_toolbox_handles_large_text(data):
    text = '["' + "я" * 500_000 + '"]'
    with Port(BINS, LANE, "toolbox", data, {READ: text, WRITE: True}) as port:
        session, view = port.open("index")
        editor = pick(port, session, view, "Format JSON", "Open Editor")
        shown = port.act(session, field(editor, "query")["actionId"], value=text)
        assert field(shown, "result")["value"] == ""
        assert any("too large to show" in d["text"] for d in items(shown, "Form.Description"))
        port.act(session, action(shown, "Copy Result"), query=text, result="")
        assert writes(port) == ['[\n  "' + "я" * 500_000 + '"\n]']


# Markdown to Plain Text

def test_markdown_is_pasted_as_plain_text(data):
    source = "# Hi\r\n\r\n- **a** [b](http://c.d)\r\n- `x*y`"
    with Port(BINS, LANE, "markdown-to-plain-text", data, {READ: source, PASTE_TEXT: True}) as port:
        _, reply = port.open("index")
        assert reply["mode"] == "no-view", reply
        assert port.calls[1:] == [(PASTE_TEXT, {"text": "Hi\n\n• a b\n• x*y"})], port.calls


def test_markdown_does_not_rewrite_a_plain_clipboard(data):
    with Port(BINS, LANE, "markdown-to-plain-text", data, {READ: "Just text\r\n", PASTE: {"ok": True}}) as port:
        port.open("index")
        assert port.calls[1:] == [(PASTE, {})], port.calls


def test_markdown_with_no_text_changes_nothing(data):
    clips = iter(["", " \n ", None, "---\n\n![](a.png)"])
    with Port(BINS, LANE, "markdown-to-plain-text", data, {READ: lambda _: next(clips)}) as port:
        for error in ("no text on the clipboard",) * 3 + ("holds no text",):
            port.open("index", error=error)
        assert {method for method, _ in port.calls} == {READ}


# Silent Mention

def test_silent_mention_copies_the_argument(data):
    with Port(BINS, LANE, "silent-mention", data, {WRITE: True}) as port:
        port.open("index", arguments={"text": "@я at x.com #1"})
        assert writes(port) == [f"@{JOINER}я at x.{JOINER}com #{JOINER}1"], port.calls
        port.open("index", arguments={"text": "nobody"}, error="no @, # or .")
        assert len(port.calls) == 1


def test_silent_mention_replaces_the_selection(data):
    selected = iter(["hi @ann", "", "nobody", RuntimeError("no focus")])
    effects = {"host.selection.read": lambda _: next(selected), PASTE_TEXT: True, "host.window.visibility": None}
    with Port(BINS, LANE, "silent-mention", data, effects) as port:
        port.open("index")
        assert port.calls == [
            ("host.window.visibility", {"visible": False}),
            ("host.selection.read", {"kind": "text"}),
            (PASTE_TEXT, {"text": f"hi @{JOINER}ann"}),
        ], port.calls
        for error in ("No text is selected", "no @, # or .", "No text is selected"):
            port.calls.clear()
            port.open("index", error=error)
            assert [m for m, _ in port.calls] == ["host.window.visibility", "host.selection.read", "host.window.visibility"]
            assert port.calls[-1][1] == {"visible": True}


def test_copy_zero_width_space(data):
    with Port(BINS, LANE, "silent-mention", data, {WRITE: True}) as port:
        port.open("copy-zero-width-space")
        assert port.calls == [(WRITE, {"text": JOINER})], port.calls


# Spell

def test_spell_searches_copies_pastes_and_saves(data):
    words = [{"word": "receive", "score": 9}, {"word": "relieve", "score": 3}]
    with web(lambda *_: (200, words)) as (origin, seen):
        with Port(BINS, LANE, "spell", data, {WRITE: True, PASTE_TEXT: True}, origin) as port:
            session, view = port.open("index")
            assert not items(view) and not seen
            view = port.search(session, "Recieve")
            assert titles(view) == ["Receive", "Relieve"] and items(view)[0]["subtitle"] == "9", view
            assert view["root"]["props"]["searchText"] == "Recieve"
            port.act(session, action(view, "Copy Word", items(view)[0]))
            port.act(session, action(view, "Paste Word", items(view)[1]))
            assert port.calls == [(WRITE, {"text": "Receive"}), (PASTE_TEXT, {"text": "Relieve"})]
            view = port.search(session, "RECIEVE")
            assert titles(view) == ["RECEIVE", "RELIEVE"], view
            assert len(seen) == 1, "the second search must use the saved answer"
            port.act(session, action(view, "Clear Saved Words"))
            port.search(session, "recieve")
            assert len(seen) == 2
        with Port(BINS, LANE, "spell", data, {}, origin) as port:
            session, _ = port.open("index")
            view = port.search(session, "recieve")
            assert len(seen) == 2 and "saved" in view["root"]["children"][0]["props"]["subtitle"]
            spanish, _ = port.open("index", preferences={"language": "es"})
            port.search(spanish, "año & más?")
        assert seen[0][1:4] == ("api.datamuse.com", "/words", "sp=recieve"), seen
        assert parse_qs(seen[2][3]) == {"sp": ["año & más?"], "v": ["es"]}, seen


def test_spell_recovers_after_failures(data):
    answers = [(503, "down"), (429, "slow"), (404, ""), (200, "not json"), (200, {"message": "no"}), (200, []),
               (200, [{"word": "ok", "score": 1}])]
    with web(lambda *_: answers.pop(0)) as (origin, _):
        with Port(BINS, LANE, "spell", data, {}, origin) as port:
            session, _ = port.open("index")
            view = port.search(session, "ok")
            for _ in range(4):
                assert items(view, "List.EmptyView")[0]["title"] == "Could not look up words", view
                view = port.act(session, action(view, "Refresh"))
            assert items(view, "List.EmptyView")[0]["title"] == "Could not look up words", view
            view = port.act(session, action(view, "Refresh"))
            assert items(view, "List.EmptyView")[0]["title"] == "No matching words", view
            assert titles(port.search(session, "okk")) == ["ok"]
            view = port.search(session, "👋" * 500)
            assert "too long" in items(view, "List.EmptyView")[0]["description"]


# Discord Timestamps

def test_timestamp_copies_the_current_time(data):
    with Port(BINS, LANE, "discord-timestamps", data, {WRITE: True, PASTE_TEXT: True}) as port:
        session, view = port.open("timestamp")
        assert len(items(view)) == 12 and view["refreshMs"] == 1000
        before = int(datetime.now().timestamp())
        port.act(session, action(view, "Copy to Clipboard", row(view, "Relative Time")))
        port.act(session, action(view, "Paste to Active App", row(view, "Epoch Time")))
        stamp = int(re.fullmatch(r"<t:(\d+):R>", port.calls[0][1]["text"])[1])
        assert before <= stamp <= before + 5, port.calls
        assert port.calls[1][0] == PASTE_TEXT and before * 1000 <= int(port.calls[1][1]["text"])
        again = port.refresh(session)
        assert again["mode"] == "view" and again["actions"] == view["actions"], "ids must survive a refresh"


def test_timestamp_uses_a_chosen_date(data):
    with Port(BINS, LANE, "discord-timestamps", data, {WRITE: True}) as port:
        session, view = port.open("timestamp", preferences={"defaultAction": "paste"})
        labels = {a["id"]: a["title"] for a in view["actions"]}
        assert labels[row(view, "Short Time")["actionIds"][0]] == "Paste to Active App"
        form = port.act(session, action(view, "Choose a Date"))
        assert re.fullmatch(r"\d{4}-\d\d-\d\d \d\d:\d\d:\d\d", field(form, "date")["value"])
        assert port.refresh(session)["mode"] == "unchanged", "a refresh must not close the form"
        form = port.act(session, action(form, "Set Date"), date="next week")
        assert "cannot be read" in field(form, "date")["error"] and field(form, "date")["value"] == "next week"
        view = port.act(session, action(form, "Set Date"), date="2024-02-29 13:05")
        assert row(view, "Long Date")["subtitle"] == "February 29, 2024"
        assert row(view, "Short Time")["subtitle"] == "1:05 PM"
        port.act(session, action(view, "Copy to Clipboard", row(view, "Long Date/Time")))
        expected = int(datetime(2024, 2, 29, 13, 5).timestamp())
        assert port.calls == [(WRITE, {"text": f"<t:{expected}:F>"})], port.calls
        view = port.act(session, action(view, "Use Current Time"))
        assert view["refreshMs"] == 1000 and row(view, "Long Date")["subtitle"] != "February 29, 2024"


def test_timestamp_reads_a_snowflake(data):
    clips = iter(["hello", "", "175928847299117063"])
    with Port(BINS, LANE, "discord-timestamps", data, {READ: lambda _: next(clips)}) as port:
        session, view = port.open("timestamp")
        guide = port.act(session, action(view, "What Is a Snowflake?"))
        assert "Developer Mode" in guide["root"]["props"]["markdown"]
        view = port.act(session, guide["root"]["props"]["backActionId"])
        for _ in range(2):
            view = port.act(session, action(view, "Use Snowflake from Clipboard"))
            assert view["effects"][0]["style"] == "failure" and view["refreshMs"] == 1000, view
        view = port.act(session, action(view, "Use Snowflake from Clipboard"))
        assert row(view, "ISO Date/Time")["subtitle"] == "2016-04-30T11:18:25.796Z", view
        assert row(view, "Relative Time")["subtitle"].endswith("years ago")


if __name__ == "__main__":
    run(globals())
