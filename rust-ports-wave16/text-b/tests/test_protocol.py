"""Protocol tests for the text-b lane. Run through tools/verify.py."""
import base64
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import re
import sys
from tempfile import TemporaryDirectory

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, titles  # noqa: E402

BINS = sys.argv[1]
READ, WRITE, PASTE = "host.clipboard.read", "host.clipboard.write", "host.clipboard.pasteText"
SELECT, WINDOW, CONFIRM = "host.selection.read", "host.window.visibility", "host.dialog.confirm"


# ---- Helpers ----

def port(slug, data, **effects):
    return Port(BINS, LANE, slug, data, {WRITE: True, **effects})


class Desk:
    """A made-up clipboard and selection; nothing real is read or changed."""

    def __init__(self, copied="", selected=""):
        self.copied, self.selected, self.pasted, self.visible = copied, selected, None, True
        self.effects = {READ: lambda _: self.copied, WRITE: self.write, PASTE: self.paste, SELECT: self.select, WINDOW: self.show}

    def write(self, params):
        self.copied = params["text"]
        return True

    def paste(self, params):
        assert not self.visible, "Tezbar has to be hidden before a paste"
        self.pasted = params["text"]
        return True

    def select(self, _):
        assert not self.visible, "Tezbar has to be hidden before the selection is read"
        return self.selected or RuntimeError("Nothing is selected")

    def show(self, params):
        self.visible = params["visible"]
        return True


def desk(slug, data, copied="", selected="", **more):
    it = Desk(copied, selected)
    return it, Port(BINS, LANE, slug, data, {**it.effects, **more})


def said(reply):
    """Everything the notices of a reply say."""
    parts = [reply.get("message"), *(e.get(key) for e in reply.get("effects") or [] for key in ("title", "message"))]
    return " ".join(filter(None, parts))


def wrote(p):
    return [params["text"] for name, params in p.calls if name == WRITE][-1]


def fields(view):
    return {n["props"]["id"]: n["props"] for n in view["root"]["children"] if n["props"].get("id")}


def words(view):
    """All texts of the descriptions in a form."""
    return "\n".join(n["props"]["text"] for n in nodes(view["root"]) if n["type"] == "Form.Description")


# ---- Advanced Replace ----

def add_rule(p, session, view, **values):
    form = p.act(session, action(view, "Create New"))
    return p.act(session, action(form, "Create Rule"), **values)


def test_rules_replace_text(data):
    it, p = desk("advanced-replace", data, copied="из буфера", selected="раз  два")
    with p:
        session, view = p.open("advanced-replace")
        assert titles(view, "List.EmptyView") == ["No rules yet"]
        view = add_rule(p, session, view, title="Тире 👋", description="d", **{"regex-0": r"\s+", "replacement-0": "-"})
        assert "Created" in said(view) and titles(view) == ["Тире 👋"]
        done = p.act(session, action(view, "Run and Paste"))
        assert (it.pasted, it.visible) == ("раз-два", False) and "Pasted" in said(done)
        # Without a selection the clipboard is used.
        it.selected = ""
        view = p.act(session, action(done, "Run and Copy"))
        assert (it.copied, it.visible) == ("из-буфера", True) and "Copied" in said(view)
        p.act(session, action(view, "Run and Copy"), error="nothing in the text matches")
        it.copied = ""
        p.act(session, action(view, "Run and Paste"), error="There is no text")
        assert it.visible


def test_rules_cut_out_text(data):
    it, p = desk("advanced-replace", data, copied='<a title="Имя">42</a>')
    with p:
        session, view = p.open("advanced-replace")
        form = p.act(session, action(view, "Create New"))
        assert "replacement-0" in fields(form) and "output" not in fields(form)
        form = p.act(session, fields(form)["type"]["actionId"], value="cutPaste")
        assert "key-0" in fields(form) and "replacement-0" not in fields(form)
        typed = {"type": "cutPaste", "title": "Cut", "key-0": "{NAME}", "regex-0": 'title="(.*?)"'}
        form = p.act(session, action(form, "Add Replacement Item"), **typed)
        assert fields(form)["regex-0"]["defaultValue"] == 'title="(.*?)"' and "regex-1" in fields(form)
        form = p.act(session, action(form, "Create Rule"), **typed, **{"key-1": "N", "regex-1": "(", "output": ""})
        assert fields(form)["output"]["error"] and fields(form)["regex-1"]["error"] and "correction" in said(form)
        view = p.act(session, action(form, "Create Rule"), **typed, **{"key-1": "N", "regex-1": r"\d+", "output": "{NAME}: {N}"})
        view = p.act(session, action(view, "Run and Copy"))
        assert it.copied == "Имя: 42"
        form = p.act(session, action(view, "Edit"))
        form = p.act(session, action(form, "Remove Last Item"))
        assert "regex-1" not in fields(form) and "type" not in fields(form)


def test_rules_are_managed(data):
    it, p = desk("advanced-replace", data, copied="a", **{CONFIRM: {"response": 0}})
    with p:
        session, view = p.open("advanced-replace")
        for title in ("b", "A", "c"):
            view = add_rule(p, session, view, title=title, **{"regex-0": "a", "replacement-0": title})
        order = view["root"]["props"]["searchBarAccessory"]["props"]["actionId"]
        view = p.act(session, order, value="alphabetical")
        assert titles(view) == ["A", "b", "c"]
        view = p.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value="manual")
        assert titles(view) == ["b", "A", "c"]
        view = p.act(session, action(view, "Move Down", items(view)[0]))
        assert titles(view) == ["A", "b", "c"]
        view = p.act(session, action(view, "Move Up", items(view)[2]))
        assert titles(view) == ["A", "c", "b"]
        form = p.act(session, action(view, "Duplicate", items(view)[0]))
        assert fields(form)["title"]["defaultValue"] == "A (duplicated)"
        view = p.act(session, form["root"]["props"]["backActionId"])
        form = p.act(session, action(view, "Edit", items(view)[0]))
        view = p.act(session, action(form, "Save Changes"), title="Я", **{"regex-0": "a"})
        # The order is remembered, and a refusal deletes nothing.
        _, again = p.open("advanced-replace")
        assert titles(again) == ["Я", "c", "b"]
        p.act(session, action(view, "Delete", items(view)[1]))
        assert titles(p.open("advanced-replace")[1]) == ["Я", "c", "b"]
        p.effects[CONFIRM] = {"response": 1}
        assert titles(p.act(session, action(view, "Delete", items(view)[1]))) == ["Я", "b"]


def test_quick_slots(data):
    names = ["quick-slot-1", "quick-slot-2", "quick-slot-3", "quick-slot-4", "quick-slot-5", "quick-slot-6"]
    it, p = desk("advanced-replace", data, copied="a", **{CONFIRM: {"response": 1}})
    with p:
        for number, name in enumerate(names, 1):
            p.open(name, error=f"Quick Slot {number} is empty")
        session, view = p.open("advanced-replace")
        view = add_rule(p, session, view, title="Upper", **{"regex-0": "(.+)", "replacement-0": r"\U$1!"})
        for number, name in enumerate(names):
            slots = p.act(session, action(view, "Assign to Quick Slot"))
            view = p.act(session, action(slots, "Assign", items(slots)[number]))
            assert f"Quick Slot {number + 1}" in said(view)
            it.selected, it.pasted = f"я{number}", None
            _, done = p.open(name)
            assert it.pasted == f"Я{number}!" and "Upper" in done["message"]
        it.selected = "b"
        p.open("quick-slot-1", preferences={"resultType": "copy"})
        assert it.copied == "B!"
        slots = p.act(session, action(view, "Assign to Quick Slot"))
        view = p.act(session, action(slots, "Clear This Slot", items(slots)[0]))
        p.open("quick-slot-1", error="Quick Slot 1 is empty")
        p.act(session, action(view, "Delete"))
        p.open("quick-slot-2", error="Quick Slot 2 is empty")


# ---- Append Clipboard ----

def test_append_and_prepend(data):
    it, p = desk("append-clipboard", data, copied="один", selected=" 👋 ")
    with p:
        _, done = p.open("append-to-clipboard")
        assert it.copied == "один\n 👋 " and "Appended" in done["message"]
        it.copied = "один"
        _, done = p.open("prepend-to-clipboard", preferences={"appendSeparator": "{tab}|", "trimBeforeAppendSelectedText": True})
        assert it.copied == "👋\t|один" and "Prepended" in done["message"]
        it.copied = ""
        p.open("append-to-clipboard", preferences={"trimAppendedText": True})
        assert it.copied == "👋"
        it.selected = ""
        p.open("append-to-clipboard", error="No text is selected")
        assert it.copied == "👋" and it.visible
        calls = len(p.calls)
        p.open("merge-clipboard", arguments={"mergeNum": "3"}, error="only the text copied last")
        assert len(p.calls) == calls


# ---- Chinese Character Converter ----

def test_chinese_conversions(data):
    it, p = desk("chinese-character", data, copied="剪贴板", selected="“汉语”")
    with p:
        _, done = p.open("simplified-to-traditional")
        assert it.pasted == "『漢語』" and "漢語" in done["message"]
        p.open("simplified-to-traditional", preferences={"simplifiedToTraditionalQuoteStyle": False})
        assert it.pasted == "“漢語”"
        it.selected = ""
        p.open("chinese-to-pinyin")
        assert it.pasted == "jiǎn tiē bǎn"
        p.open("chinese-to-pinyin", preferences={"tones": "num", "actionAfterConversion": "Copy"}, arguments={"text": "汉语 ok"})
        assert it.copied == "han4 yu3 ok"
        p.open("traditional-to-simplified", preferences={"actionAfterConversion": "Copy"}, arguments={"text": "「漢語」👋"})
        assert it.copied == "‘汉语’👋"
        it.copied = " "
        p.open("traditional-to-simplified", error="There is no text")
        assert it.visible


# ---- Chinese Numbers ----

def test_chinese_numbers(data):
    with port("chinese-numbers", data) as p:
        session, view = p.open("index")
        assert titles(view, "List.EmptyView") == ["Type a number"]
        view = p.search(session, "1020.5")
        assert titles(view) == ["一千零二十点五", "壹仟零贰拾点伍", "一点零二零五乘以十的三次方", "人民币壹仟零贰拾元伍角"]
        p.act(session, action(view, "Copy", items(view)[3]))
        assert wrote(p) == "人民币壹仟零贰拾元伍角"
        for wrong in ("раз", "👋", "9" * 1000):
            assert titles(p.search(session, wrong), "List.EmptyView") == ["That is not a number I can write"]


# ---- Clean Text ----

def test_clean_text_list(data):
    it, p = desk("clean-text", data, copied="«раз»  два", selected="1. «three»  \u200bfour", **{"host.navigation.popToRoot": True})
    with p:
        session, view = p.open("clean-text")
        assert it.visible and len(titles(view)) == 7
        details = {n["props"]["title"]: n["children"][0]["props"]["markdown"] for n in nodes(view["root"]) if n["type"] == "List.Item"}
        assert details["Remove Numbering"].startswith("«three»") and details["Unify Quotes"].startswith('1\\. "three"')
        quotes = next(i for i in items(view) if i["title"] == "Unify Quotes")
        view = p.act(session, action(view, "Paste to Active App", quotes))
        assert (it.pasted, it.visible) == ('1. "three"  \u200bfour', False)
        assert titles(view, "List.Section") == ["Recent", "All Modifications"] and titles(view)[0] == "Unify Quotes"
        view = p.act(session, action(view, "Pin", items(view)[3]))
        pinned = titles(view)[0]
        assert titles(view, "List.Section") == ["Pinned", "Recent", "All Modifications"]
        view = p.act(session, action(view, "Clear Recent"))
        view = p.open("clean-text")[1]
        assert titles(view, "List.Section") == ["Pinned", "All Modifications"] and titles(view)[0] == pinned
        # The other source, the other action and the way back to the main search.
        settings = {"source": "clipboard", "action": "copy", "popToRoot": True, "defaultQuoteType": "smart-double"}
        session, view = p.open("clean-text", preferences=settings)
        row = next(i for i in items(view) if i["title"] == "Unify Quotes")
        assert row["actionIds"][0] == action(view, "Copy to Clipboard", row)
        view = p.act(session, row["actionIds"][0])
        assert it.copied == "“раз”  два" and p.calls[-1][0] == "host.navigation.popToRoot"
        view = p.act(session, action(view, "Unpin All"))
        assert titles(view, "List.Section") == ["Recent", "All Modifications"]
        it.copied = it.selected = ""
        session, view = p.open("clean-text")
        assert titles(view, "List.EmptyView") == ["Nothing to clean"]
        it.copied = "слово " * 100_000
        view = p.act(session, action(view, "Refresh Text"))
        assert "Only the beginning" in json.dumps(view)


def test_clean_text_combinations(data):
    it, p = desk("clean-text", data, copied="другое", selected="- «раз»\u200b\n- два. три")
    with p:
        p.open("combo1", error="Switch on some modifications")
        settings = {"singleParagraph": True, "removeNumbering": True, "unifyQuotes": True, "removeInvisibleCharacters": True, "defaultLineBreakFormat": "LF"}
        _, done = p.open("combo1", preferences=settings)
        assert it.pasted == '"раз" два. три\n' and "4 modifications" in done["message"]
        _, done = p.open("combo2", preferences={"action": "copy"})
        assert it.copied == "- «Раз»\u200b\n- Два. Три" and "1 modification" in done["message"]
        it.copied = it.selected = ""
        p.open("combo2", error="There is no text to clean")
        assert it.visible


# ---- Clipboard Utilities ----

def test_clipboard_calculations(data):
    it, p = desk("clipboard-utilities", data, copied="2")
    with p:
        session, view = p.open("perform-action-on-last-n-clipboard-items")
        assert titles(view) == ["2"]
        for text in ("4", "4", "9"):
            it.copied = text
            view = p.refresh(session)
        assert view["root"]["children"][0]["props"]["title"].startswith("3 items")
        assert titles(view) == ["9", "4", "2"]
        assert p.refresh(session)["mode"] == "unchanged"
        form = p.act(session, action(view, "Choose Up To This Item", items(view)[1]))
        form = p.act(session, action(form, "Perform Action"), action="+")
        assert it.copied == "13"
        form = p.act(session, action(form, "Perform Action"), action="Average")
        assert it.copied == "6.5"
        form = p.act(session, fields(form)["action"]["actionId"], value="custom")
        broken = p.act(session, action(form, "Perform Action"), action="custom", **{"custom-action": "(a, b) =>"})
        assert fields(broken)["custom-action"]["error"]
        form = p.act(session, action(broken, "Perform Action"), action="custom",
                     **{"custom-action": "(a, b) => a + '/' + b", "is-strings": True})
        assert it.copied == "9/4" and "9/4" in said(form)
        # The result itself is not collected.
        view = p.act(session, form["root"]["props"]["backActionId"])
        assert p.refresh(session)["mode"] == "unchanged" and titles(view) == ["9", "4", "2"]
        view = p.act(session, action(view, "Remove from List", items(view)[0]))
        assert titles(view) == ["4", "2"]
        form = p.act(session, action(view, "Type Items"))
        view = p.act(session, action(form, "Add Items"), lines="пять\n\n👋")
        assert titles(view) == ["👋", "пять", "4", "2"]
        form = p.act(session, action(view, "Choose Up To This Item", items(view)[3]))
        p.act(session, action(form, "Perform Action"), action="*", error="is not a number")
        assert not list(data.rglob("storage.json")), "Copied texts are not written to disk"


def test_clipboard_items_are_split(data):
    it, p = desk("clipboard-utilities", data, copied="1\n2\n\n3")
    with p:
        session, view = p.open("perform-action-on-last-n-clipboard-items")
        view = p.act(session, action(view, "Split Into Lines"))
        assert titles(view) == ["1", "2", "3"]
        view = p.act(session, action(view, "Clear List"))
        assert titles(view, "List.EmptyView") == ["Nothing collected yet"]
        view = p.act(session, action(view, "Add Copied Text"))
        assert len(titles(view)) == 1
        it.copied = "x" * 200_000
        assert "too long" in said(p.refresh(session))
        it.copied = ""
        session, view = p.open("perform-action-on-last-n-clipboard-items")
        p.act(session, action(view, "Add Copied Text"), error="There is no text")


# ---- De-duplicate Text ----

def test_deduplicator(data):
    with port("deduplicator", data) as p:
        session, view = p.open("deduplicator")
        copy = action(view, "De-duplicate and Copy")
        done = p.act(session, copy, input="б\n а \nб\r\n\n👋\nа")
        assert wrote(p) == "б\nа\n👋\n" and "3 lines" in said(done) and "2 duplicates" in said(done)
        p.act(session, copy, input=" \n ", error="Enter some text")
        p.act(session, copy, input="строка\n" * 200_000)
        assert wrote(p) == "строка\n"


# ---- Fix Link Embeds ----

def test_links_are_fixed(data):
    it, p = desk("fix-link-embeds", data, copied="👋 https://x.com/a/status/1", selected="https://www.reddit.com/r/a/comments/1/b/")
    with p:
        _, done = p.open("clipboard")
        assert it.copied == "👋 https://fxtwitter.com/a/status/1" and "1 link" in done["message"]
        p.open("clipboard", error="No Twitter")
        p.open("selected")
        assert it.copied == "https://vxreddit.com/r/a/comments/1/b/"
        p.open("args", arguments={"link": "https://www.instagram.com/reel/A1/"})
        assert it.copied == "https://fxig.seria.moe/reel/A1/"
        p.open("args", arguments={"link": "https://www.instagram.com/reel/A1/"}, preferences={"replaceInstagram": False}, error="settings allow")
        p.open("args", arguments={"link": "https://x.com/a/status/1"}, preferences={"enabled": False}, error="switched off")
        it.copied = it.selected = ""
        p.open("clipboard", error="no text on the clipboard")
        p.open("selected", error="No text is selected")
        assert it.visible


# ---- Invisible Text Detector ----

def test_invisible_form(data):
    it, p = desk("invisible-text-detector", data)
    with p:
        session, view = p.open("open-invisible-text-detector")
        typed = fields(view)["input"]["actionId"]
        view = p.act(session, typed, value="при\u200bвет — “я”")
        assert fields(view)["input"]["actionId"] == typed, "Fast typing needs a fixed id"
        assert "1 invisible" in words(view) and "при🟪вет 🟩 🟩я🟩" in words(view)
        view = p.act(session, fields(view)["codes"]["actionId"], value=True)
        assert "[U+200B]" in words(view)
        view = p.act(session, action(view, "Fix Only Invisible Characters"), input="при\u200bвет — “я”")
        field = fields(view)["input"]
        assert (field["value"], field["replacementBase"]) == ("привет — “я”", "при\u200bвет — “я”")
        p.act(session, action(view, "Fix All Unicode Characters"), input="привет — “я”", error="would be lost")
        view = p.act(session, action(view, "Fix All Unicode Characters"), input="“café” — ok…\t.")
        assert fields(view)["input"]["value"] == '"cafe" - ok...    .'
        p.act(session, action(view, "Copy Text"))
        assert it.copied == '"cafe" - ok...    .'
        p.act(session, action(view, "Paste Text to Active App"))
        assert it.pasted == it.copied
        view = p.act(session, action(view, "See Example"))
        detail = p.act(session, action(view, "Analyze Details"))
        assert "U+200B" in detail["root"]["props"]["markdown"]
        p.act(session, action(detail, "Copy Analysis"))
        assert "U+00AD" in it.copied
        view = p.act(session, detail["root"]["props"]["backActionId"])
        view = p.act(session, action(view, "Clear"))
        assert fields(view)["input"]["value"] == ""
        p.act(session, action(view, "Copy Text"), input="", error="Enter some text")
        view = p.act(session, typed, value="👋" * 40_000)
        assert "Only the beginning" in words(view)


def test_invisible_quick_commands(data):
    it, p = desk("invisible-text-detector", data, copied="буфер\u200b", selected="вы\u00adбор…")
    with p:
        _, done = p.open("fix-invisible-characters")
        assert it.copied == "выбор…" and "before 1 invisible" in done["message"]
        it.copied = "буфер\u200b"
        p.open("fix-invisible-characters", preferences={"preferSelectedText": False, "actionAfterClean": "paste"})
        assert it.pasted == "буфер"
        p.open("fix-invisible-characters", preferences={"defaultCleanMode": "all"}, error="would be lost")
        assert it.copied == "буфер\u200b" and it.visible
        _, done = p.open("analyze-clipboard-invisible-characters")
        assert "U+00AD" in it.copied and "Invisible: 1" in done["message"]
        _, done = p.open("analyze-clipboard-invisible-characters", preferences={"showToasts": False})
        assert not said(done)
        it.copied = it.selected = ""
        p.open("analyze-clipboard-invisible-characters", error="There is no text")


# ---- Large Type ----

def pictures(view):
    found = re.findall(r"!\[Text\]\(data:image/png;base64,([^)]+)\)", view["root"]["props"]["markdown"])
    pngs = [base64.b64decode(data) for data in found]
    assert all(png.startswith(b"\x89PNG") for png in pngs)
    return pngs


def test_large_type(data):
    it, p = desk("large-type", data, copied="+7 701 <b>", selected="выбор 👋", **{"host.settings.open": True})
    with p:
        session, view = p.open("index")
        show = action(view, "Show in Large Type")
        p.act(session, show, text=" \n", error="Enter some text")
        view = p.act(session, show, text="Привет 👋 7")
        assert len(pictures(view)) == 1
        p.act(session, action(view, "Copy Text"))
        assert it.copied == "Привет 👋 7"
        form = p.act(session, view["root"]["props"]["backActionId"])
        assert fields(form)["text"]["defaultValue"] == "Привет 👋 7"
        view = p.act(session, action(form, "Show in Large Type"), text="слово " * 50_000)
        assert 1 < len(pictures(view)) <= 20 and "Only its beginning" in view["root"]["props"]["markdown"]

        it.copied = "+7 701 <b>"
        session, view = p.open("show-clipboard")
        plain = pictures(view)[0]
        assert pictures(p.open("show-clipboard", preferences={"colorCode": False})[1])[0] != plain
        assert pictures(p.open("show-clipboard", preferences={"indexedType": True})[1])[0] != plain
        assert pictures(p.open("show-clipboard", preferences={"fontStyle": "monospace"})[1])[0] != plain
        p.act(session, action(view, "Open Settings"))
        it.copied = ""
        view = p.act(session, action(view, "Refresh"))
        assert "no text on the clipboard" in view["root"]["props"]["markdown"]

        session, view = p.open("show-selected-text")
        assert pictures(view) and it.visible
        p.act(session, action(view, "Copy Text"))
        assert it.copied == "выбор 👋"
        it.selected = ""
        assert "No text is selected" in p.open("show-selected-text")[1]["root"]["props"]["markdown"]


# ---- NATO Phonetic Alphabet ----

def test_nato_alphabet(data):
    with port("nato-phonetic-alphabet", data) as p:
        session, view = p.open("full-alphabet")
        assert len(items(view)) == 36 and items(view)[0]["subtitle"] == "Alfa"
        p.act(session, action(view, "Copy Code Word", items(view)[25]))
        assert wrote(p) == "Zulu"
        session, view = p.open("spell", arguments={"Term": "Hi 5 ю*"})
        text = view["root"]["props"]["markdown"]
        assert "Hotel India\n\nFive\n\nю \\*" in text and "HOH\\-TEL" in text
        p.act(session, action(view, "Copy Telephony"))
        assert wrote(p) == "Hotel India\nFive\nю *"
        p.act(session, action(view, "Copy Pronunciation"))
        assert wrote(p) == "HOH-TEL IN-DEE-AH\nFIFE\nю *"
        p.open("spell", arguments={"Term": "  "}, error="Enter text")
        assert "first 2,000" in p.open("spell", arguments={"Term": "слово" * 10_000})[1]["root"]["props"]["markdown"]


# ---- UTM Campaign Builder ----

def test_utm_links(data):
    with port("utm-campaign-builder", data) as p:
        session, view = p.open("index")
        copy = action(view, "Copy Campaign URL")
        bad = p.act(session, copy, url="example.com")
        assert "full address" in fields(bad)["url"]["error"]
        for name, value in {"url": "https://example.com/p?id=7#x", "name": "Весна 1", "source": "mail"}.items():
            view = p.act(session, fields(view)[name]["actionId"], value=value)
        link = "https://example.com/p?id=7&utm_campaign=%D0%92%D0%B5%D1%81%D0%BD%D0%B0+1&utm_source=mail#x"
        assert link in words(view)
        view = p.act(session, action(view, "Copy Campaign URL"), url="https://example.com/p?id=7#x", name="Весна 1", source="mail")
        assert wrote(p) == link and "Copied" in said(view)
        # The page is remembered, and an existing link fills the form.
        assert fields(p.open("index")[1])["url"]["defaultValue"] == "https://example.com/p?id=7#x"
        view = p.open("index", arguments={"utm": link})[1]
        assert fields(view)["name"]["defaultValue"] == "Весна 1" and fields(view)["url"]["defaultValue"] == "https://example.com/p?id=7#x"
        assert fields(p.open("index", arguments={"utm": "👋"})[1])["url"]["error"]


# ---- Wiggle Text ----

def test_wiggle(data):
    with port("wiggle-text", data) as p:
        session, view = p.open("index")
        assert fields(view)["height"]["defaultValue"] == "20"
        copy = action(view, "Copy Wiggle")
        bad = p.act(session, copy, textfield=" ", height="200", width="x", ease="linear")
        assert all(fields(bad)[name]["error"] for name in ("textfield", "height", "width"))
        done = p.act(session, action(bad, "Copy Wiggle"), textfield="я 👋", height="3", width="3", ease="linear")
        assert wrote(p) == "я 👋\n я 👋\n  я 👋\n  я 👋\n я 👋\nя 👋\n" and "6 lines" in said(done)
        assert "error" not in fields(done)["height"]


def attempt(test):
    with TemporaryDirectory(prefix="tezbar-w16-", ignore_cleanup_errors=True) as folder:
        try:
            test(Path(folder))
        except Exception as error:
            return f"{type(error).__name__} {str(error)[:1500]}"


def run_all():
    """Like `run` of the harness, but three at a time: every test has its own process and folder."""
    tests = [test for name, test in sorted(globals().items()) if name.startswith("test_") and callable(test)]
    failed = 0
    with ThreadPoolExecutor(3) as pool:
        for test, error in zip(tests, pool.map(attempt, tests), strict=True):
            failed += error is not None
            print("ok  " if error is None else "FAIL", test.__name__, error or "", flush=True)
    print(f"{len(tests) - failed} passed, {failed} failed")
    sys.exit(1 if failed or not tests else 0)


if __name__ == "__main__":
    run_all()
