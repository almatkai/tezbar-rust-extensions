"""Protocol tests for the design-tools-01 lane. Run through tools/verify.py.

Every request goes to a local server, every link, copy and question to this file, "ssh" is a Python
script that only waits, and "Downloads" is a folder of the test. Nothing here can reach an account,
an SSH host, a browser or the clipboard.
"""
from contextlib import contextmanager
from datetime import date, datetime, timezone
import json
from pathlib import Path
import sys
import time
from urllib.parse import parse_qsl, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
GRID = "Grid.Item"


# --- helpers ----------------------------------------------------------------------------------

class Site:
    """Canned answers by "METHOD host/path"; a key may end with "*". An answer is JSON data, text or
    bytes, a finished (status, body), or a function of (query, body, headers) that returns one of these."""

    def __init__(self, table):
        self.table, self.down, self.calls = table, None, []

    def find(self, key):
        if key in self.table:
            return self.table[key]
        return next((answer for known, answer in self.table.items() if known.endswith("*") and key.startswith(known[:-1])), None)

    def __call__(self, method, host, path, query, headers, body):
        key = f"{method} {host}{unquote(path)}"
        query = dict(parse_qsl(query, keep_blank_values=True))
        headers = {name.lower(): value for name, value in headers.items()}
        sent = json.loads(body) if body else None
        self.calls.append((key, query, sent, headers))
        if self.down:
            return self.down
        answer = self.find(key)
        if callable(answer):
            answer = answer(query, sent, headers)
        if answer is None:
            return 404, {"error": f"no {key}"}
        return answer if isinstance(answer, tuple) else (200, answer)

    def sent(self, key):
        return [call for call in self.calls if call[0] == key]


@contextmanager
def drive(data, slug, site=None, secrets=(), effects=None, env=None):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret may be
    in a view, a host call or a readable file."""
    say = {"response": 1}
    simple = ["shell.open", "clipboard.write", "clipboard.writeImage", "clipboard.writeFiles", "settings.open", "window.visibility"]
    host = {**{f"host.{name}": True for name in simple}, "host.dialog.confirm": lambda _: dict(say), **(effects or {})}
    env = {"TEZBAR_PORT_FIXTURE_DOWNLOADS": str(data / "Downloads"), **(env or {})}
    with web(site or Site({})) as (origin, _), Port(BINS, LANE, slug, data / "store", host, origin, env) as port:
        port.say, replies, inner = say, [], port.request

        def request(method, **params):
            reply = inner(method, **params)
            replies.append(reply)
            return reply
        port.request = request
        yield port
        shown = json.dumps([replies, port.calls], ensure_ascii=False)
        for secret in secrets:
            assert secret not in shown, f"{secret} was shown"
    for file in data.rglob("*"):
        if file.is_file():
            raw = file.read_bytes()
            for secret in secrets:
                assert secret.encode() not in raw, f"{secret} is readable in {file.name}"


def item(view, title, kind="List.Item"):
    found = [i for i in items(view, kind) if i["title"] == title]
    assert found, f"No row {title!r} in {titles(view, kind)}"
    return found[0]


def press(port, session, view, title, row=None, kind="List.Item", **values):
    return port.act(session, action(view, title, row and item(view, row, kind)), **values)


def tap(port, session, view, title, row):
    return press(port, session, view, title, row, GRID)


def offers(view, row, kind="List.Item"):
    """The titles of the actions of a row."""
    ids = item(view, row, kind)["actionIds"]
    return [a["title"] for a in view["actions"] if a["id"] in ids]


def choose(port, session, view, value):
    return port.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value=value)


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def fields(view):
    """The form fields by their names, without the round that a restarted form adds."""
    found = [n["props"] for n in nodes(view["root"]) if n["type"].startswith("Form.") and n["type"].count(".") == 1]
    return {p["id"].split("~")[0]: p for p in found if p.get("id")}


def fill(port, session, view, button, **values):
    """Presses a button of a form as the app does, with every field in the answer."""
    form = fields(view)
    unknown = [name for name in values if name not in form and not name.startswith("_")]
    assert not unknown, f"No fields {unknown} in {list(form)}"
    sent = {p["id"]: values.get(name, p.get("defaultValue")) for name, p in form.items()}
    sent.update({name: value for name, value in values.items() if name.startswith("_")})
    return port.act(session, action(view, button), **sent)


def typed(view):
    return {name: p.get("defaultValue") for name, p in fields(view).items()}


def wrong(view):
    return sorted(name for name, p in fields(view).items() if p.get("error"))


def notice(reply):
    return " ".join(f"{e.get('title') or ''}: {e.get('message') or ''}" for e in reply.get("effects") or [])


def facts(view, row=None):
    root = view["root"] if row is None else next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == row)
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(root) if n["type"].endswith("Metadata.Label")}


def notes(view, row):
    return [a["text"] for a in item(view, row)["accessories"]]


def says(view):
    """The text of an empty list or of a Detail."""
    root = view["root"]
    if root["type"] == "Detail":
        return root["props"]["markdown"].replace("\\", "")
    kind = "Grid.EmptyView" if root["type"] == "Grid" else "List.EmptyView"
    return " ".join(f"{e['title']} {e['description']}" for e in items(view, kind))


def sections(view, kind="List.Section"):
    return {n["props"]["title"]: [c["props"]["title"] for c in n["children"]] for n in nodes(view["root"]) if n["type"] == kind}


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def used(port, method):
    return [params for name, params in port.calls if name == method]


def opened(port):
    return used(port, "host.shell.open")[-1]["target"]


def copied(port):
    return used(port, "host.clipboard.write")[-1]["text"]


def until(what, probe, seconds=20):
    deadline = time.time() + seconds
    while time.time() < deadline:
        found = probe()
        if found:
            return found
        time.sleep(0.05)
    raise AssertionError(f"Timed out: {what}")


def screen(port, session, test, what, view=None):
    """Asks for a new drawing until `test(view)` holds, as the app does by its clock."""
    if view and test(view):
        return view
    seen = []

    def probe():
        view = port.refresh(session)
        if view.get("root"):
            seen[:] = [view]
            return view if test(view) else None
    try:
        return until(what, probe)
    except AssertionError as error:
        raise AssertionError(f"{error}; last: {json.dumps(seen, ensure_ascii=False)[:900]}") from None


def fails_then_recovers(port, site, command, garbage, **options):
    """Opens a command while the service is broken in several ways, then again when it works."""
    session = view = None
    for down, words in [((503, "<h1>down</h1>"), "HTTP 503"), ((200, "no data"), garbage), ((429, "", {"Retry-After": "60"}), "limits"), ((404, ""), "HTTP 404")]:
        site.down = down
        if session is None:
            session, view = port.open(command, **options)
        else:
            view = press(port, session, view, "Refresh")
        assert words in says(view) and not titles(view) and not titles(view, GRID), (words, says(view))
        assert "<h1>" not in json.dumps(view)
    site.down = None
    return session, press(port, session, view, "Refresh")


# --- Color Palette Manager --------------------------------------------------------------------

def test_palette_is_typed_saved_and_managed(data):
    with drive(data, "palette-colors") as port:
        session, view = port.open("save-color-palette")
        view = fill(port, session, view, "Save Palette", color1="red")
        assert "Check the Form" in notice(view) and wrong(view) == ["color1", "name"] and typed(view)["color1"] == "red"
        view = fill(port, session, view, "Save Palette", name="ж" * 31, description="ю" * 151, color1="")
        assert wrong(view) == ["color1", "description", "name"]
        view = fill(port, session, view, "Add New Empty Color Field", name="Лето 🌞", description="", color1="#ff5733")
        assert typed(view)["name"] == "Лето 🌞" and {"color1", "color2"} <= set(fields(view))
        view = fill(port, session, view, "Add New Empty Color Field", color2="#FFF")
        shown = fill(port, session, view, "Preview Palette", color3="oops")
        assert [i["subtitle"] for i in items(shown, GRID)] == ["#ff5733", "#FFF"]
        view = back(port, session, shown)
        # The app names the field that had the focus.
        view = fill(port, session, view, "Remove Color", color3="#000000", _focusedField=fields(view)["color2"]["id"])
        assert "Color 2 Removed" in notice(view) and "color3" not in fields(view) and typed(view)["color2"] == "#000000"

        view = fill(port, session, view, "Add Keywords", newKeywords="Warm, тёплый")
        assert wrong(view) == ["newKeywords"]
        view = fill(port, session, view, "Add Keywords", newKeywords="Warm, summer")
        assert "Keywords Updated" in notice(view) and typed(view)["keywords"] == ["warm", "summer"] and typed(view)["newKeywords"] == ""
        view = fill(port, session, view, "Add Keywords", newKeywords="!warm")
        assert typed(view)["keywords"] == ["summer"]
        view = fill(port, session, view, "Save Palette")
        assert "Palette Saved" in notice(view) and titles(view) == ["Лето 🌞"] and notes(view, "Лето 🌞") == ["2"]
        assert facts(view, "Лето 🌞")["Mode"] == "Light"

        session, view = port.open("manage-color-palettes")
        press(port, session, view, "Copy Link to Coolors.co", "Лето 🌞")
        assert copied(port) == "https://coolors.co/ff5733-000000"
        press(port, session, view, "Copy Colors as JSON", "Лето 🌞")
        assert json.loads(copied(port))["colors"] == ["#ff5733", "#000000"]
        for title, part in [("Copy Colors as CSS Classes", "color: #ff5733;"), ("Copy Colors as CSS Variables", "-2: #000000;"), ("Copy Colors as Plain Text", "1. #ff5733")]:
            press(port, session, view, title, "Лето 🌞")
            assert part in copied(port), copied(port)
        grid = press(port, session, view, "Preview Palette", "Лето 🌞")
        tap(port, session, grid, "Copy Color 2", "Color 2")
        assert copied(port) == "#000000"
        view = press(port, session, back(port, session, grid), "Duplicate Palette", "Лето 🌞")
        assert titles(view) == ["Лето 🌞", "Лето 🌞 Copy"]
        view = press(port, session, view, "Edit Palette", "Лето 🌞 Copy")
        view = fill(port, session, view, "Save Palette", name="Night", mode="dark", color1="#112233")
        assert "Palette Updated" in notice(view) and titles(view) == ["Лето 🌞", "Night"] and facts(view, "Night")["Mode"] == "Dark"
        assert titles(port.search(session, "SUMMER лето")) == ["Лето 🌞"]
        assert "No Matches" in says(port.search(session, "нет 🎨"))
        view = port.search(session, "")
        port.say["response"] = 0
        view = press(port, session, view, "Delete Palette", "Night")
        assert titles(view) == ["Лето 🌞", "Night"]
        port.say["response"] = 1
        view = press(port, session, view, "Delete Palette", "Night")
        assert "Palette Deleted" in notice(view) and titles(view) == ["Лето 🌞"]
        view = press(port, session, view, "Create Palette", "Лето 🌞")
        view = fill(port, session, view, "Clear Form", name="x", color1="y")
        assert not any(typed(view)[name] for name in ["name", "color1"])


def test_palette_is_imported_from_a_list(data):
    with drive(data, "palette-colors") as port:
        session, view = port.open("import-color-palette")
        view = fill(port, session, view, "Save Palette", name="A", pasted="#FFF; red\n#12", separator="")
        assert "Not a HEX color: red, #12" in notice(view) and wrong(view) == ["pasted"]
        view = fill(port, session, view, "Save Palette", pasted=";".join(f"#{n:06x}" for n in range(16)))
        assert "at most 15" in notice(view)
        view = fill(port, session, view, "Save Palette", pasted=" ")
        assert "at least one" in notice(view)
        view = fill(port, session, view, "Save Palette", pasted="#FFF | #1E90FF\n#fff", separator="|")
        assert "without 1 duplicate" in notice(view) and notes(view, "A") == ["2"]


def test_palette_is_made_by_ai(data):
    asked = []

    def ai(params):
        asked.append(params["prompt"])
        if asked[-1].startswith("Choose"):
            return 'Sure: ["#1b4332", "#D8F3DC", "green"]'
        return '"Туманный лес"' if asked[-1].startswith("Name") else "Calm greens. " * 40
    with drive(data, "palette-colors", effects={"host.ai.ask": ai}) as port:
        idea = "a foggy forest 🌲"
        session, view = port.open("create-colors-with-ai", arguments={"prompt": idea, "totalColors": "3", "creativity": "high"})
        assert titles(view, GRID) == ["#1B4332", "#D8F3DC"] and "3 colors" in asked[0] and idea in asked[0]
        view = tap(port, session, view, "Select Color #D8F3DC", "#D8F3DC")
        assert titles(view, GRID) == ["#1B4332", "✓ #D8F3DC"]
        view = tap(port, session, view, "Select All Colors", "#1B4332")
        view = tap(port, session, view, "Deselect Color #1B4332", "✓ #1B4332")
        tap(port, session, view, "Copy Color", "#1B4332")
        assert copied(port) == "#1B4332" and len(asked) == 3
        view = tap(port, session, view, "Save 1 Color as Palette", "#1B4332")
        assert typed(view)["name"] == "Туманный лес" and typed(view)["color1"] == "#D8F3DC" and 0 < len(typed(view)["description"]) <= 150
        view = fill(port, session, view, "Save Palette")
        assert titles(view) == ["Туманный лес"]
        _, view = port.open("create-colors-with-ai", arguments={"prompt": "  "})
        assert "Say What to Create" in says(view) and len(asked) == 3


def test_palette_ai_can_fail(data):
    answers = [RuntimeError("no provider"), "I cannot do that", "[]"]
    with drive(data, "palette-colors", effects={"host.ai.ask": lambda _: answers.pop(0) if answers else '["#fff"]'}) as port:
        session, view = port.open("create-colors-with-ai", arguments={"prompt": "x"})
        assert "Tezbar AI Did Not Answer" in says(view)
        for _ in range(2):
            view = press(port, session, view, "Refresh")
            assert "No Colors" in says(view)
        assert titles(press(port, session, view, "Refresh"), GRID) == ["#FFF"]


# --- IconPark ---------------------------------------------------------------------------------

PARK = "GET cdn.jsdelivr.net/npm/@icon-park/svg@1.4.2"


def iconpark():
    names = [{"name": f"shape-{n}", "title": "形状", "category": "Base", "tag": ["форма"]} for n in range(100)]
    names.append({"name": "arrow-up", "title": "箭头", "category": "Arrows", "tag": ["up"]})
    drawing = ('function(e){return\'<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg" width="\'+e.size+\'" viewBox="0 0 48 48">'
               '<path d="M4 4h9" fill="\'+e.colors[1]+\'" stroke="\'+e.colors[0]+\'" stroke-width="\'+e.strokeWidth+\'"/></svg>\'}')
    module = "function t(e,k){return k}" + "".join(f'var i{n}=t("{icon["name"]}",{drawing});' for n, icon in enumerate(names))
    return Site({f"{PARK}/icons.json": names, f"{PARK}/+esm": module})


def test_iconpark_icons_are_found_copied_and_saved(data):
    site = iconpark()
    with drive(data, "iconpark", site) as port:
        session, view = port.open("search-icons")
        assert len(titles(view, GRID)) == 96 and [n["props"]["subtitle"] for n in nodes(view["root"]) if n["type"] == "Grid.Section"] == ["1 to 96 of 101"]
        assert item(view, "Shape 0", GRID)["content"]["value"]["source"]["dark"].startswith("data:image/svg+xml;base64,")
        view = tap(port, session, view, "Next Page", "Shape 0")
        assert titles(view, GRID) == ["Shape 96", "Shape 97", "Shape 98", "Shape 99", "Arrow Up"] and "Previous Page" in offers(view, "Shape 96", GRID)
        view = port.search(session, "箭头")
        assert titles(view, GRID) == ["Arrow Up"]
        assert "No Icons Found" in says(port.search(session, "нет " + "🎨" * 200))
        view = choose(port, session, port.search(session, ""), "Arrows")
        assert titles(view, GRID) == ["Arrow Up"]

        view = tap(port, session, view, "Copy SVG Code", "Arrow Up")
        assert "SVG Copied" in notice(view) and copied(port).endswith("</svg>")
        assert all(part in copied(port) for part in ['width="12em"', 'fill="none"', 'stroke="#333"', 'stroke-width="3"'])
        form = tap(port, session, view, "Configure Icon Style", "Arrow Up")
        assert "outlineFill" in fields(form) and "twoToneFill" not in fields(form)
        form = port.act(session, fields(form)["theme"]["actionId"], value="two-tone", **{**typed(form), "size": "24"})
        assert {"twoToneFill", "twoToneSecond"} <= set(fields(form)) and typed(form)["size"] == "24"
        form = fill(port, session, form, "Save Style", twoToneFill="голубой")
        assert wrong(form) == ["twoToneFill"]
        view = fill(port, session, form, "Save Style", twoToneFill="#ABC", strokeWidth="1")
        assert "Style Saved" in notice(view)
        for name in ["arrow-up.svg", "arrow-up (2).svg"]:
            view = tap(port, session, view, "Download SVG Icon", "Arrow Up")
            saved = (data / "Downloads" / name).read_text(encoding="utf-8")
            assert all(part in saved for part in ['width="24em"', 'fill="#85B5FF"', 'stroke="#ABC"', 'stroke-width="1"']), saved
        form = tap(port, session, view, "Configure Icon Style", "Arrow Up")
        assert typed(form)["theme"] == "two-tone"
        view = press(port, session, form, "Reset Style")
        view = tap(port, session, view, "Copy SVG Code", "Arrow Up")
        assert 'stroke="#333"' in copied(port)
        tap(port, session, view, "Open IconPark", "Arrow Up")
        assert opened(port).startswith("https://iconpark.oceanengine.com/")
        # The package is fetched once, also for the next start, and again only on request.
        assert len(site.calls) == 2
        tap(port, session, view, "Refresh Icons", "Arrow Up")
        assert len(site.calls) == 4
    site.down = (503, "")
    with drive(data, "iconpark", site) as port:
        assert len(titles(port.open("search-icons")[1], GRID)) == 96


def test_iconpark_recovers(data):
    site = iconpark()
    with drive(data, "iconpark", site) as port:
        _, view = fails_then_recovers(port, site, "search-icons", "something unexpected")
        assert len(titles(view, GRID)) == 96


# --- Avatar -----------------------------------------------------------------------------------

GENERATOR = "GET cdn.jsdelivr.net/npm/@multiavatar/multiavatar@1.0.7/multiavatar.js"
PNG = b"\x89PNG\r\n\x1a\nsample"


def generator():
    """A file with the structure of the real generator and shapes of our own."""
    parts = ["env", "clo", "head", "mouth", "eyes", "top"]
    colours = ", ".join(f'"{part}": ["#{n}{n}{n}"]' for n, part in enumerate(parts, 1))
    themes = "".join(f'"{n:02}": {{' + "".join(f'"{theme}": {{{colours}}},' for theme in "ABC") + "},\n" for n in range(16))
    shapes = "".join(f"sP['{n:02}']['{part}'] = '<path d=\"M0 0h9v9z\" id=\"{part}-{n}\" style=\"fill:#01;\"/>';\n" for n in range(16) for part in parts)
    return (f"var themes = {{\n{themes}}};\nvar sP = [];\nvar svgStart = '<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 20 20\">';\n"
            f"var svgEnd = '</svg>';\n{shapes}")


def avatars():
    dice = "GET api.dicebear.com/8.x"
    return Site({GENERATOR: generator(), f"{dice}/micah/svg": lambda q, *_: f"<svg><title>{q['seed']}</title></svg>", f"{dice}/micah/png": PNG, f"{dice}/bottts/png": "<html>"})


def test_avatars_are_made_from_the_text(data):
    site = avatars()
    with drive(data, "avatar", site) as port:
        session, view = port.open("generate-avatar", preferences={"columns": "5"})
        assert view["root"]["props"]["columns"] == 5
        groups = sections(view, "Grid.Section")
        assert groups["Multiavatar"] == ["Multiavatar"] and len(groups["DiceBear"]) == 17
        first = item(view, "Multiavatar", GRID)["content"]
        view = port.search(session, "Аня & Co 🙂")
        assert item(view, "Multiavatar", GRID)["content"] != first
        address = "https://api.dicebear.com/8.x/micah/svg?seed=%D0%90%D0%BD%D1%8F+%26+Co+%F0%9F%99%82"
        assert item(view, "Micah", GRID)["content"]["source"] == address
        tap(port, session, view, "Copy SVG URL", "Micah")
        assert copied(port) == address
        tap(port, session, view, "Copy PNG URL", "Micah")
        assert copied(port) == address.replace("/svg?", "/png?")
        tap(port, session, view, "Show Avatar in Browser", "Micah")
        assert opened(port) == address
        tap(port, session, view, "Open Multiavatar License", "Multiavatar")
        assert opened(port) == "https://multiavatar.com/license"
        view = tap(port, session, view, "Copy SVG Code", "Micah")
        assert copied(port) == "<svg><title>Аня & Co 🙂</title></svg>"
        view = tap(port, session, view, "Copy SVG Code", "Multiavatar")
        assert copied(port).startswith("<svg ") and "head-" in copied(port) and "SVG Code Copied" in notice(view)
        assert "Copy SVG URL" not in offers(view, "Multiavatar", GRID)
        view = tap(port, session, view, "Copy PNG Avatar", "Multiavatar")
        assert Path(used(port, "host.clipboard.writeImage")[-1]["path"]).read_bytes().startswith(PNG[:8])
        view = tap(port, session, view, "Copy SVG Avatar", "Micah")
        paths = used(port, "host.clipboard.writeFiles")[-1]["paths"]
        assert len(paths) == 1 and paths[0].endswith("micah.svg") and "<svg" in Path(paths[0]).read_text(encoding="utf-8")
        view = tap(port, session, view, "Download PNG Avatar", "Micah")
        assert "Avatar Saved" in notice(view) and [f.read_bytes() for f in (data / "Downloads").glob("micah-*.png")] == [PNG]
        view = tap(port, session, view, "Download SVG Avatar", "Multiavatar")
        assert len(list((data / "Downloads").glob("multiavatar-*.svg"))) == 1
        view = tap(port, session, view, "Download PNG Avatar", "Bottts")
        assert "not a picture" in notice(view)
        view = tap(port, session, view, "Copy SVG Code", "Personas")
        assert "HTTP 404" in notice(view) and titles(view, GRID)
        tap(port, session, view, "Open Settings", "Micah")
        assert used(port, "host.settings.open") == [{"section": "extensions"}]
        view = tap(port, session, view, "Random Seed", "Micah")
        assert len(view["root"]["props"]["searchText"]) == 16 and address != item(view, "Micah", GRID)["content"]["source"]
        view = choose(port, session, view, "dicebear")
        assert list(sections(view, "Grid.Section")) == ["DiceBear"]
        view = choose(port, session, view, "multiavatar")
        assert titles(view, GRID) == ["Multiavatar"]
        assert len(site.sent(GENERATOR)) == 1


def test_avatar_options_and_list(data):
    with drive(data, "avatar", avatars()) as port:
        session, view = port.open("generate-avatar", preferences={"layout": "List"})
        assert facts(view, "Micah")["Designer"] == "Micah Lanier" and facts(view, "Micah")["Seed"] == "your-custom-seed"
        form = press(port, session, view, "Advanced Options", "Micah")
        form = fill(port, session, form, "Save Options", background="red", radius="99", scale="abc")
        assert wrong(form) == ["background", "radius", "scale"]
        view = fill(port, session, form, "Save Options", background="#FFCC00", radius="10", scale="", flip=True)
        assert "Options Saved" in notice(view)
        plain = "https://api.dicebear.com/8.x/micah/svg?seed=your-custom-seed"
        assert facts(view, "Micah")["URL"] == plain + "&backgroundColor=ffcc00&radius=10&flip=true"
        form = press(port, session, view, "Advanced Options", "Micah")
        assert typed(form)["radius"] == "10" and typed(form)["flip"] is True
        view = press(port, session, back(port, session, form), "Reset Options", "Multiavatar")
        assert facts(view, "Micah")["URL"] == plain


def test_avatar_works_without_multiavatar(data):
    site = avatars()
    failed = "Multiavatar could not be loaded"
    with drive(data, "avatar", site) as port:
        site.down = (503, "<h1>down</h1>")
        session, view = port.open("generate-avatar")
        for down, words in [((200, "no data"), "something unexpected"), ((429, "", {"Retry-After": "60"}), "limits"), ((404, ""), "HTTP 404")]:
            assert failed in titles(view, GRID) and "Micah" in titles(view, GRID) and "<h1>" not in json.dumps(view)
            site.down = down
            view = tap(port, session, view, "Refresh", failed)
            assert words in item(view, failed, GRID)["subtitle"]
        view = tap(port, session, view, "Copy SVG Code", "Micah")
        assert "Not Found" in notice(view)
        site.down = None
        assert "Multiavatar" in titles(tap(port, session, view, "Refresh", failed), GRID)


# --- Paper ------------------------------------------------------------------------------------

def test_paper_is_written_read_and_deleted(data):
    with drive(data, "paper") as port:
        session, view = port.open("index")
        assert "No Papers Here" in says(view)
        form = press(port, session, view, "Create New Paper")
        form = fill(port, session, form, "Create Paper", name=" ", created="", category="нет")
        assert wrong(form) == ["category", "created", "name"]
        text = "# Привет 🙂\n\n- one\n- *two*"
        view = fill(port, session, form, "Create Paper", name="План", created="2026-03-05", content=text, category="work", description="на год")
        assert "Paper Created" in notice(view) and sections(view) == {"Work": ["План"]} and notes(view, "План") == ["Mar 5, 2026"]
        page = press(port, session, view, "Read Paper", "План")
        assert page["root"]["props"]["markdown"] == text
        press(port, session, page, "Copy Content")
        assert copied(port) == text
        form = press(port, session, page, "Edit Paper")
        assert typed(form)["content"] == text and typed(form)["category"] == "work"
        page = fill(port, session, form, "Save Paper", name="План Б", content="", category="ideas")
        assert "Paper Saved" in notice(page) and "This paper is empty" in says(page)
        view = back(port, session, page)
        assert sections(view) == {"Ideas": ["План Б"]}
        assert titles(port.search(session, "ГОД план")) == ["План Б"]
        assert "No Matching Paper" in says(port.search(session, "nothing"))
        view = port.search(session, "")
        port.say["response"] = 0
        view = press(port, session, view, "Delete Paper", "План Б")
        assert titles(view) == ["План Б"]
        port.say["response"] = 1
        view = press(port, session, view, "Delete Paper", "План Б")
        assert "Paper Deleted" in notice(view) and not titles(view)
        view = choose(port, session, view, "deleted")
        assert titles(view) == ["План Б"] and "Delete Paper" not in offers(view, "План Б")
        # Saving a deleted paper brings it back.
        form = press(port, session, view, "Edit Paper", "План Б")
        fill(port, session, form, "Save Paper", category="personal")
        assert sections(port.open("index")[1]) == {"Personal": ["План Б"]}


def test_paper_categories(data):
    with drive(data, "paper") as port:
        session, view = port.open("create-paper")
        view = fill(port, session, view, "Create Paper", name="One", content="1", category="ideas")
        assert "Paper Created" in notice(view) and typed(view)["name"] == "" and typed(view)["content"] == ""
        view = fill(port, session, view, "Create Paper", name="Two", category="work")
        session, view = port.open("index")
        assert sections(view) == {"Ideas": ["One"], "Work": ["Two"]}
        form = press(port, session, view, "Create New Category", "One")
        for bad in ["", "two words", "IDEAS", "deleted"]:
            form = fill(port, session, form, "Create Category", name=bad)
            assert wrong(form) == ["name"], bad
        view = fill(port, session, form, "Create Category", name="Рецепты", color="Red")
        assert "Category Created" in notice(view)
        view = choose(port, session, view, "рецепты")
        assert "No Papers Here" in says(view)
        view = press(port, session, choose(port, session, view, "all"), "Update Category", "One")
        view = fill(port, session, view, "Update Category", category="ideas", name="Мысли💡", color="Green")
        assert "Category Updated" in notice(view) and sections(view) == {"Мысли💡": ["One"], "Work": ["Two"]}
        form = press(port, session, view, "Delete Category", "One")
        port.say["response"] = 0
        form = fill(port, session, form, "Delete Category", category="work")
        assert "Category Deleted" not in notice(form) and "It has 1 paper" in used(port, "host.dialog.confirm")[-1]["message"]
        port.say["response"] = 1
        view = fill(port, session, form, "Delete Category", category="work")
        assert "Category Deleted" in notice(view) and sections(view) == {"Мысли💡": ["One"]}
        assert titles(choose(port, session, view, "deleted")) == ["Two"]


# --- SSH Tunnel Manager -----------------------------------------------------------------------

# Stands for ssh: writes down its arguments, then only waits. It ends by itself after 40 seconds.
WAITER = """import json, os, sys, time
folder, args = sys.argv[1], sys.argv[2:]
with open(os.path.join(folder, "started"), "a", encoding="utf-8") as log:
    log.write(json.dumps(args) + "\\n")
def say(text):
    with open(args[args.index("-E") + 1], "a", encoding="utf-8") as log:
        log.write(text + "\\r\\n")
host = args[-1]
if "refused.example" in host:
    say("ssh: connect to host refused.example port 22: Connection refused")
    sys.exit(255)
end = time.time() + (2.5 if "short.example" in host else 40)
try:
    with open(os.path.join(folder, "beats"), "a") as beats:
        while time.time() < end:
            beats.write(".")
            beats.flush()
            time.sleep(0.05)
except BaseException as error:
    with open(os.path.join(folder, "crash"), "a", encoding="utf-8") as log:
        log.write(repr(error))
    raise
say("Timeout, server short.example not responding.")
"""


def waiter(data):
    folder = data / "fake"
    folder.mkdir(exist_ok=True)
    script = folder / "waiter.py"
    script.write_text(WAITER, encoding="utf-8")
    return folder, {"TEZBAR_PORT_FIXTURE_SSH": json.dumps([sys.executable, str(script), str(folder)])}


def started(folder):
    log = folder / "started"
    return [json.loads(line) for line in log.read_text(encoding="utf-8").splitlines()] if log.exists() else []


def beating(folder):
    """Whether a stand-in is alive: it adds to its file all the time."""
    crash = folder / "crash"
    assert not crash.exists(), crash.read_text(encoding="utf-8")
    before = len((folder / "beats").read_bytes())
    time.sleep(0.6)
    return len((folder / "beats").read_bytes()) > before


def test_tunnel_is_opened_kept_and_closed(data):
    folder, env = waiter(data)
    with drive(data, "ssh-tunnel-manager", env=env) as port:
        session, view = port.open("index")
        assert "No Tunnels Found" in says(view)
        form = press(port, session, view, "Create Tunnel")
        form = fill(port, session, form, "Create Tunnel", name="", localPort="70000", user="-l", sshHost="-oProxyCommand=x", remotePort="0")
        assert wrong(form) == ["localPort", "name", "remotePort", "sshHost", "user"] and typed(form)["localPort"] == "70000"
        view = fill(port, session, form, "Create Tunnel", name="База 🗄", localPort="8080", user="me", sshHost="a.example", remotePort="5432")
        assert "Tunnel Created" in notice(view) and notes(view, "База 🗄") == ["Stopped"] and not started(folder)
        assert facts(view, "База 🗄")["Target Host"] == "localhost"
        view = press(port, session, view, "Connect", "База 🗄")
        assert "Tunnel Started" in notice(view) and notes(view, "База 🗄") == ["Running"] and facts(view, "База 🗄")["Pid"].isdigit()
        [words] = started(folder)
        assert words[-5:] == ["-p", "22", "-L", "8080:localhost:5432", "me@a.example"] and "BatchMode=yes" in words
        assert "root" not in port.refresh(session)
    # The tunnel outlives the command, and the next one knows it.
    assert beating(folder)
    with drive(data, "ssh-tunnel-manager", env=env) as port:
        session, view = port.open("index")
        assert notes(view, "База 🗄") == ["Running"] and "Connect" not in offers(view, "База 🗄")
        port.say["response"] = 0
        view = press(port, session, view, "Disconnect", "База 🗄")
        assert notes(view, "База 🗄") == ["Running"] and beating(folder)
        port.say["response"] = 1
        view = press(port, session, view, "Disconnect and Exit", "База 🗄")
        assert "Tunnel Closed" in notice(view) and notes(view, "База 🗄") == ["Stopped"] and not beating(folder)
        assert used(port, "host.window.visibility") == [{"visible": False}]
        view = press(port, session, view, "Connect and Exit", "База 🗄")
        assert notes(view, "База 🗄") == ["Running"] and len(used(port, "host.window.visibility")) == 2 and len(started(folder)) == 2
        port.say["response"] = 0
        view = press(port, session, view, "Delete Tunnel", "База 🗄")
        assert titles(view) == ["База 🗄"] and beating(folder)
        port.say["response"] = 1
        view = press(port, session, view, "Delete Tunnel", "База 🗄")
        assert "Tunnel Deleted" in notice(view) and "No Tunnels Found" in says(view) and not beating(folder)
        assert not list((data / "store").glob("*.log"))


def test_tunnel_problems_are_told(data):
    folder, env = waiter(data)
    key = data / "key"
    key.write_text("not a real key", encoding="utf-8")
    base = {"user": "me", "remotePort": "80"}
    with drive(data, "ssh-tunnel-manager", env=env) as port:
        session, view = port.open("index")
        form = press(port, session, view, "Create Tunnel")
        view = fill(port, session, form, "Create And Establish Tunnel", name="A", localPort="1", sshHost="refused.example", **base)
        assert "Tunnel Created, but Not Open" in notice(view) and "Connection refused" in notice(view)
        assert notes(view, "A") == ["Stopped"] and "Connection refused" in facts(view, "A")["Last Message"]
        view = press(port, session, view, "Connect", "A")
        assert "The Tunnel Did Not Open" in notice(view) and notes(view, "A") == ["Stopped"]
        form = press(port, session, view, "Create Tunnel", "A")
        form = fill(port, session, form, "Create Tunnel", name="A", localPort="1", sshHost="b.example", **base)
        assert wrong(form) == ["localPort", "name"]
        view = fill(port, session, form, "Create And Establish Tunnel", name="B", localPort="2", sshHost="short.example", type="remote", identityFile=[str(key)], **base)
        assert "Tunnel Created and Started" in notice(view) and notes(view, "B") == ["Running"]
        words = started(folder)[-1]
        assert words[words.index("-i") + 1] == str(key) and words[-2:] == ["2:localhost:80", "me@short.example"] and words[-3] == "-R"
        # It ends by itself, and the list notices.
        view = screen(port, session, lambda v: notes(v, "B") == ["Stopped"], "the end of the tunnel")
        assert "not responding" in facts(view, "B")["Last Message"]
        key.unlink()
        view = press(port, session, view, "Connect", "B")
        assert "identity file" in notice(view) and len(started(folder)) == 3
    with drive(data, "ssh-tunnel-manager") as port:
        session, view = port.open("index")
        assert "ssh program was not found" in notice(press(port, session, view, "Connect", "A"))


# --- Trakt Manager ----------------------------------------------------------------------------

CLIENT = "client0123456789abcdefclient"
API, AUTH = "api.trakt.tv", "auth.trakt.tv"
SECRETS = (CLIENT, "-token-secret")


def ids(number, slug):
    return {"trakt": number, "slug": slug, "imdb": f"tt000{number}"}


def film(number, name, year=2001):
    return {"title": name, "year": year, "runtime": 100, "overview": "About *it*.", "ids": ids(number, f"film-{number}"),
            "images": {"poster": [f"media.trakt.tv/film-{number}.webp"]}, "homepage": "javascript:alert(1)"}


def episode(number, part, name):
    return {"season": 1, "number": part, "title": name, "ids": {"trakt": number}}


FILM = film(1, "Фильм 🎬")
SHOW = {"title": "Шоу", "year": 2020, "ids": ids(7, "sho"), "images": {"poster": ["media.trakt.tv/sho.webp"]}}


class Trakt(Site):
    def __init__(self, **table):
        read, count = f"GET {API}", {"movies": 1, "shows": 1, "episodes": 1}
        super().__init__({
            f"{read}/sync/watchlist/movies/added": [{"listed_at": "2026-01-01T00:00:00.000Z", "movie": FILM}], f"{read}/sync/watchlist/shows/added": [],
            f"{read}/sync/ratings/*": [], f"{read}/sync/watched/movies": [{"plays": 1, "movie": FILM}], f"{read}/sync/watched/shows": [],
            f"{read}/users/me/watching": (204, ""),
            f"{read}/search/movie,show": lambda q, *_: [{"movie": FILM}, {"show": SHOW}, None, {"movie": {}}] if q["query"] == "шоу" else [],
            f"POST {API}/sync/watchlist": {"added": count}, f"POST {API}/sync/history": {"added": count}, f"POST {API}/sync/ratings": {"added": count},
            **{f"POST {API}/{path}/remove": {"deleted": count} for path in ["sync/watchlist", "sync/history", "sync/ratings"]},
            f"POST {AUTH}/oauth/device/code": self.code, f"POST {AUTH}/oauth/device/token": self.token, f"POST {AUTH}/oauth/token": self.renew,
        })
        self.waits, self.bad, self.given, self.lasts, self.over = [], set(), 0, 600_000, False

    def __call__(self, method, host, path, query, headers, body):
        token = {name.lower(): value for name, value in headers.items()}.get("authorization", "").removeprefix("Bearer ")
        if host == API and token in self.bad:
            return 401, ""
        return super().__call__(method, host, path, query, headers, body)

    def code(self, _, sent, __):
        if sent != {"client_id": CLIENT}:
            return 403, ""
        return {"device_code": "device-token-secret", "user_code": "ABCD-1234", "verification_url": "https://trakt.tv/activate", "expires_in": 600, "interval": 1}

    def token(self, _, sent, __):
        assert sent == {"code": "device-token-secret", "client_id": CLIENT}
        return (self.waits.pop(0), "") if self.waits else self.fresh()

    def fresh(self):
        self.given += 1
        return {"access_token": f"access-{self.given}-token-secret", "refresh_token": f"refresh-{self.given}-token-secret", "expires_in": self.lasts}

    def renew(self, _, sent, __):
        assert sent["grant_type"] == "refresh_token" and sent["refresh_token"] == f"refresh-{self.given}-token-secret", "a refresh token works once"
        self.lasts = 600_000
        return (400, "") if self.over else self.fresh()

    def posts(self, path):
        return [sent for _, _, sent, _ in self.sent(f"POST {API}{path}")]


def trakt(data, site):
    return drive(data, "trakt-manager", site, SECRETS)


def sign_in(port, command="search-media"):
    session, view = port.open(command)
    view = fill(port, session, view, "Continue", client=f" {CLIENT} ")
    assert "ABCD-1234" in says(view), says(view)
    return session, screen(port, session, lambda v: "ABCD-1234" not in says(v), "the sign-in")


def test_trakt_sign_in(data):
    site = Trakt()
    with trakt(data, site) as port:
        session, view = port.open("search-media")
        press(port, session, view, "Copy Redirect URI")
        assert copied(port) == "urn:ietf:wg:oauth:2.0:oob"
        press(port, session, view, "Open Your Trakt Apps")
        assert opened(port) == "https://app.trakt.tv/settings/apps"
        view = fill(port, session, view, "Continue", client="ключ")
        assert wrong(view) == ["client"] and not site.calls
        view = fill(port, session, view, "Continue", client="another0123456789")
        assert "Client ID Not Accepted" in notice(view)
        view = fill(port, session, view, "Continue", client=CLIENT)
        press(port, session, view, "Copy Code")
        press(port, session, view, "Open Trakt")
        assert copied(port) == "ABCD-1234" and opened(port) == "https://trakt.tv/activate"
        view = press(port, session, view, "Cancel")
        assert "short code" in says(view)
        # Trakt says that the code was refused, then that nobody has typed it yet.
        site.waits = [418, 400]
        view = press(port, session, view, "Sign In")
        view = screen(port, session, lambda v: "ABCD-1234" not in says(v), "the refusal")
        assert "refused" in notice(view)
        view = press(port, session, view, "Sign In")
        view = screen(port, session, lambda v: "ABCD-1234" not in says(v), "the sign-in")
        assert "Signed In to Trakt" in notice(view) and "Search for movies and shows" in says(view)
        until("a request", lambda: site.sent(f"GET {API}/users/me/watching"))
        headers = site.sent(f"GET {API}/users/me/watching")[0][3]
        assert (headers["trakt-api-key"], headers["trakt-api-version"], headers["authorization"]) == (CLIENT, "2", "Bearer access-1-token-secret")
    with trakt(data, site) as port:
        session, view = port.open("search-media")
        port.say["response"] = 0
        view = press(port, session, view, "Sign Out")
        assert "Search for movies and shows" in says(view)
        port.say["response"] = 1
        view = press(port, session, view, "Sign Out")
        assert "client" in fields(view) and "client" in fields(port.open("movies")[1])


def test_trakt_sign_in_is_renewed_once(data):
    site = Trakt()
    site.lasts = 60
    renewals = f"POST {AUTH}/oauth/token"
    with trakt(data, site) as port:
        session, _ = sign_in(port)
        view = port.search(session, "шоу")
        assert titles(view, GRID) == ["Фильм 🎬", "Шоу"] and len(site.sent(renewals)) == 1 and site.given == 2
        site.bad = {"access-2-token-secret"}
        assert titles(press(port, session, view, "Refresh"), GRID) == ["Фильм 🎬", "Шоу"] and site.given == 3
        site.bad, site.over = {"access-3-token-secret"}, True
        view = port.search(session, "шоу")
        assert "short code" in says(view) and "Sign In" in [a["title"] for a in view["actions"]]
        assert len(site.sent(renewals)) == 3


def test_trakt_search_and_marks(data):
    site = Trakt()
    with trakt(data, site) as port:
        session, _ = sign_in(port)
        view = port.search(session, "шоу")
        assert titles(view, GRID) == ["Фильм 🎬", "Шоу"] and item(view, "Фильм 🎬", GRID)["content"] == {"source": "https://media.trakt.tv/film-1.webp"}
        view = screen(port, session, lambda v: "Add to Watchlist" not in offers(v, "Фильм 🎬", GRID), "the marks", view)
        assert {"Remove from Watchlist", "Remove from History"} <= set(offers(view, "Фильм 🎬", GRID)) and "Remove from Watchlist" not in offers(view, "Шоу", GRID)
        view = tap(port, session, view, "Add to Watchlist", "Шоу")
        assert "Added to Watchlist: Шоу" in notice(view) and site.posts("/sync/watchlist") == [{"shows": [{"ids": {"trakt": 7}}]}]
        assert "Remove from Watchlist" in offers(view, "Шоу", GRID)
        view = tap(port, session, view, "Remove from Watchlist", "Шоу")
        assert "Removed from Watchlist" in notice(view)

        page = tap(port, session, view, "View Details", "Фильм 🎬")
        assert "Фильм 🎬" in says(page) and "About *it*." in says(page) and facts(page)["Runtime"] == "1h 40m" and "javascript" not in json.dumps(page)
        press(port, session, page, "Open in Trakt")
        assert opened(port) == "https://trakt.tv/movies/film-1"
        press(port, session, page, "Open in IMDb")
        assert opened(port) == "https://www.imdb.com/title/tt0001"
        page = press(port, session, press(port, session, page, "Rate…"), "Rate", "8/10")
        assert "Rating Saved" in notice(page) and facts(page)["Your Rating"] == "8/10" and site.posts("/sync/ratings")[0]["movies"][0]["rating"] == 8
        port.say["response"] = 0
        page = press(port, session, page, "Remove Rating")
        assert not site.posts("/sync/ratings/remove") and "Rate… (8/10)" in [a["title"] for a in page["actions"]]
        port.say["response"] = 1
        page = press(port, session, page, "Remove Rating")
        assert "Rating Removed" in notice(page) and len(site.posts("/sync/ratings/remove")) == 1

        form = press(port, session, page, "Mark as Watched on…")
        form = fill(port, session, form, "Mark as Watched", when="other", date="2999-01-01")
        assert wrong(form) == ["date"]
        page = fill(port, session, form, "Mark as Watched", when="unknown")
        assert "Marked as Watched" in notice(page) and site.posts("/sync/history") == [{"movies": [{"ids": {"trakt": 1}, "watched_at": "unknown"}]}]
        view = back(port, session, page)
        port.say["response"] = 0
        view = tap(port, session, view, "Remove from History", "Фильм 🎬")
        assert not site.posts("/sync/history/remove")
        port.say["response"] = 1
        view = tap(port, session, view, "Remove from History", "Фильм 🎬")
        assert "Removed from History" in notice(view) and "Remove from History" not in offers(view, "Фильм 🎬", GRID)
        assert "No Results" in says(port.search(session, "нет " + "🎬" * 300))


def test_trakt_writes_are_not_believed_or_repeated(data):
    site = Trakt()
    with trakt(data, site) as port:
        session, _ = sign_in(port)
        view = port.search(session, "шоу")
        site.table[f"POST {API}/sync/history"] = (503, "")
        view = tap(port, session, view, "Mark as Watched", "Фильм 🎬")
        assert "Service Trouble" in notice(view) and len(site.posts("/sync/history")) == 1
        site.table[f"POST {API}/sync/history"] = {"added": {"movies": 0}, "not_found": {"movies": [{}]}}
        view = tap(port, session, view, "Mark as Watched", "Фильм 🎬")
        assert "Nothing Changed" in notice(view) and len(site.posts("/sync/history")) == 2
        site.table[f"POST {API}/sync/watchlist"] = (420, "")
        view = tap(port, session, view, "Add to Watchlist", "Шоу")
        assert "Account Limit Reached" in notice(view)
        site.table[f"POST {API}/checkin"] = (409, {"expires_at": "2026-01-02T03:04:05.000Z"})
        view = tap(port, session, view, "Check In", "Фильм 🎬")
        assert "Already Watching" in notice(view) and "2026" in notice(view)


def test_trakt_seasons_and_episodes(data):
    site = Trakt()
    site.table.update({
        f"GET {API}/search/movie": [{"movie": FILM}], f"GET {API}/search/show": [{"show": SHOW}],
        f"GET {API}/search/episode": [{"episode": episode(70, 1, "Первая"), "show": SHOW}],
        f"GET {API}/shows/7/seasons": [{"number": 1, "episode_count": 2, "ids": {"trakt": 71}}],
        f"GET {API}/shows/7/seasons/1/episodes": [episode(70, 1, "Первая"), episode(72, 2, "")],
        f"GET {API}/shows/7/seasons/1/episodes/1": episode(70, 1, "Первая"),
        f"GET {API}/movies/1/related": [film(2, "Second")],
        f"POST {API}/checkin": (201, {}), f"DELETE {API}/checkin": (204, ""),
    })
    with trakt(data, site) as port:
        session, view = sign_in(port, "episodes")
        view = port.search(session, "п")
        assert [(i["title"], i["subtitle"]) for i in items(view, GRID)] == [("Первая", "Шоу · S1E1")]
        session, view = port.open("movies")
        view = tap(port, session, port.search(session, "ф"), "Similar Titles", "Фильм 🎬")
        assert titles(view, GRID) == ["Second"]
        session, view = port.open("shows")
        view = tap(port, session, port.search(session, "ш"), "Mark First Episode as Watched", "Шоу")
        assert "First Episode Marked as Watched" in notice(view) and site.posts("/sync/history")[-1]["episodes"][0]["ids"] == {"trakt": 70}
        view = tap(port, session, view, "Browse Seasons", "Шоу")
        view = tap(port, session, view, "Add to History", "Season 1")
        assert "Marked as Watched: Шоу Season 1" in notice(view) and site.posts("/sync/history")[-1]["seasons"][0]["ids"] == {"trakt": 71}
        view = tap(port, session, view, "Browse Episodes", "Season 1")
        assert titles(view, GRID) == ["Первая", "Untitled"]
        view = tap(port, session, view, "Check In", "Untitled")
        assert "Checked In: Шоу S1E2" in notice(view) and site.posts("/checkin")[0]["episode"] == {"ids": {"trakt": 72}}
        view = tap(port, session, view, "Stop Check-In", "Untitled")
        assert "Check-In Stopped" in notice(view) and "Check In" in offers(view, "Untitled", GRID)
        tap(port, session, view, "Open in Trakt", "Untitled")
        assert opened(port) == "https://trakt.tv/shows/sho/seasons/1/episodes/2"


def test_trakt_watchlist_and_history(data):
    at = "2026-01-01T{:02}:00:00.000Z".format
    parts = {"1": [(10, 10), (8, 8)], "2": [(5, 5)]}
    site = Trakt()
    site.table[f"GET {API}/sync/history/movies"] = lambda q, *_: (200, [{"watched_at": at(hour), "movie": film(n, f"Film {n}")} for n, hour in parts[q["page"]]], {"X-Pagination-Page-Count": "2"})
    site.table[f"GET {API}/sync/history/shows"] = [{"watched_at": at(hour), "episode": episode(70 + hour, hour, "E"), "show": SHOW} for hour in (9, 7)]
    with trakt(data, site) as port:
        session, view = sign_in(port, "history")
        # The older episode waits until the rest of the films is known.
        assert titles(view, GRID) == ["Film 10", "Шоу", "Film 8"] and view["root"]["props"]["pagination"] == {"hasMore": True}
        view = more(port, session)
        assert [i["subtitle"][:4] for i in items(view, GRID)] == ["2001", "S1E9", "2001", "S1E7", "2001"] and view["root"]["props"]["pagination"] == {"hasMore": False}
        assert titles(choose(port, session, view, "show"), GRID) == ["Шоу", "Шоу"]
        session, view = port.open("watchlist")
        assert titles(view, GRID) == ["Фильм 🎬"]
        view = tap(port, session, view, "Remove from Watchlist", "Фильм 🎬")
        assert "No Watchlist Available" in says(view)


def test_trakt_continue_watching(data):
    site, nexts = Trakt(), [episode(70, 1, "Первая"), episode(72, 2, "Вторая")]
    site.table[f"GET {API}/sync/playback/movies"] = [{"id": 99, "progress": 50.0, "paused_at": "2026-01-01T00:00:00.000Z", "movie": FILM}, {"id": 98, "progress": 1, "movie": film(2, "Second")}]
    site.table[f"GET {API}/sync/progress/up_next_nitro"] = lambda *_: [{"show": SHOW, "progress": {"aired": 3, "completed": 0, "last_watched_at": "2026-02-01T00:00:00.000Z", "next_episode": nexts[0]}}]
    site.table.update({f"DELETE {API}/sync/playback/99": (204, ""), f"DELETE {API}/sync/playback/98": (404, ""),
                       **{f"POST {API}/users/hidden/{name}": {"added": {"shows": 1}} for name in ["dropped", "calendar"]}})
    with trakt(data, site) as port:
        session, view = sign_in(port, "up-next")
        assert [i["subtitle"] for i in items(view, GRID)] == ["S1E1 · Первая · 3 episodes left", "1h 40m · 50m left", "1h 40m · 1h 39m left"]
        nexts.pop(0)
        view = tap(port, session, view, "Mark as Watched", "Шоу")
        assert "Marked as Watched: Шоу S1E1" in notice(view) and items(view, GRID)[0]["subtitle"].startswith("S1E2")
        view = tap(port, session, view, "Mark as Watched", "Фильм 🎬")
        assert titles(view, GRID) == ["Шоу", "Second"] and len(site.sent(f"DELETE {API}/sync/playback/99")) == 1
        port.say["response"] = 0
        for title, row in [("Drop Show", "Шоу"), ("Drop Movie", "Second")]:
            view = tap(port, session, view, title, row)
        assert titles(view, GRID) == ["Шоу", "Second"] and not site.posts("/users/hidden/dropped")
        port.say["response"] = 1
        view = tap(port, session, view, "Drop Movie", "Second")
        assert "Movie Dropped" in notice(view)
        view = tap(port, session, view, "Drop Show", "Шоу")
        assert "Show Dropped" in notice(view) and "Nothing to Continue Watching" in says(view)
        assert site.posts("/users/hidden/dropped") == site.posts("/users/hidden/calendar") == [{"shows": [{"ids": {"trakt": 7}}]}]


def test_trakt_lists(data):
    known = [{"name": "Зима", "description": "", "privacy": "private", "item_count": 1, "ids": {"trakt": 5}}]
    entry, site = {"listed_at": "2026-01-01T00:00:00.000Z", "movie": FILM}, Trakt()

    def create(_, sent, __):
        known.append({**sent, "item_count": 0, "ids": {"trakt": 6}})
        return 201, known[-1]
    lists = f"{API}/users/me/lists"
    site.table.update({f"GET {lists}": lambda *_: known, f"POST {lists}": create, f"PUT {lists}/6": lambda _, sent, __: sent, f"DELETE {lists}/5": (204, ""),
                       f"GET {lists}/5/items/movie,show,season,episode": [entry], f"POST {lists}/5/items/remove": {"deleted": {"movies": 1}},
                       f"POST {lists}/6/items": {"added": {"movies": 1}}})
    with trakt(data, site) as port:
        session, view = sign_in(port, "lists")
        assert titles(view) == ["Зима"] and notes(view, "Зима") == ["1 title", "Private"]
        view = press(port, session, view, "View Items", "Зима")
        port.say["response"] = 0
        view = press(port, session, view, "Remove from List", "Фильм 🎬")
        assert titles(view) == ["Фильм 🎬"]
        port.say["response"] = 1
        view = press(port, session, view, "Remove from List", "Фильм 🎬")
        assert "Removed from the List" in notice(view) and "This List Is Empty" in says(view)
        form = press(port, session, back(port, session, view), "Create List", "Зима")
        form = fill(port, session, form, "Create List", name="  ")
        assert wrong(form) == ["name"]
        view = fill(port, session, form, "Create List", name="Лето ☀", privacy="friends")
        assert "List Created" in notice(view) and site.posts("/users/me/lists") == [{"name": "Лето ☀", "description": "", "privacy": "friends"}]
        form = press(port, session, view, "Edit List", "Лето ☀")
        assert typed(form)["privacy"] == "friends"
        assert "List Saved" in notice(fill(port, session, form, "Save List", description="жара"))
        search, view = port.open("search-media")
        view = tap(port, search, port.search(search, "шоу"), "Add to List…", "Фильм 🎬")
        view = press(port, search, view, "Add to This List", "Лето ☀")
        assert "Added to the List" in notice(view) and titles(view, GRID)
        site.table[f"POST {lists}/6/items"] = {"added": {"movies": 0}, "existing": {"movies": 1}}
        view = press(port, search, tap(port, search, view, "Add to List…", "Фильм 🎬"), "Add to This List", "Лето ☀")
        assert "Already on the List" in notice(view)
        session, view = port.open("lists")
        port.say["response"] = 0
        view = press(port, session, view, "Delete List", "Зима")
        assert not site.sent(f"DELETE {lists}/5")
        port.say["response"] = 1
        view = press(port, session, view, "Delete List", "Зима")
        assert "List Deleted" in notice(view) and titles(view) == ["Лето ☀"]


def test_trakt_dropped_shows_and_calendar(data):
    site, now = Trakt(), datetime.now(timezone.utc)
    shows, films = f"GET {API}/calendars/my/shows/*", f"GET {API}/calendars/my/movies/*"
    site.table.update({
        f"GET {API}/users/hidden/dropped": [{"hidden_at": "2026-01-01T00:00:00.000Z", "show": SHOW}],
        f"POST {API}/users/hidden/dropped/remove": {"deleted": {"shows": 1}}, f"POST {API}/users/hidden/calendar/remove": {"deleted": {"shows": 1}},
        shows: [{"first_aired": now.isoformat(), "episode": episode(70, 1, "Первая"), "show": SHOW}, {"first_aired": "soon"}],
        films: [{"released": date.today().isoformat(), "movie": FILM}, {"released": "1999-01-01", "movie": film(2, "Old")}],
    })
    with trakt(data, site) as port:
        session, view = sign_in(port, "calendar")
        [(day, rows)] = sections(view).items()
        assert rows == ["Шоу", "Фильм 🎬"] and str(date.today().day) in day and notes(view, "Фильм 🎬") == ["Release"] and notes(view, "Шоу")[0].count(":") == 1
        site.table[films] = (500, "")
        view = choose(port, session, view, "7")
        assert sections(view)["Notice"] == ["The Calendar Is Incomplete"] and "Шоу" in titles(view)
        site.table[shows] = (500, "")
        assert "HTTP 500" in says(choose(port, session, view, "14"))
        site.table[shows] = site.table[films] = []
        session, view = port.open("calendar")
        assert "Nothing Coming Up" in says(view)
        session, view = port.open("dropped-shows")
        assert titles(view) == ["Шоу"]
        view = press(port, session, view, "Restore", "Шоу")
        assert "Show Restored" in notice(view) and "No Dropped Shows" in says(view) and len(site.posts("/users/hidden/calendar/remove")) == 1


def test_trakt_discover_recommendations_and_people(data):
    site = Trakt()
    site.table.update({
        f"GET {API}/movies/trending": [{"watchers": 5, "movie": FILM}], f"GET {API}/shows/popular": [SHOW],
        f"GET {API}/recommendations/movies": [FILM, film(2, "Second")], f"GET {API}/recommendations/shows": [SHOW], f"DELETE {API}/recommendations/movies/1": (204, ""),
        f"GET {API}/search/person": lambda q, *_: [{"person": {"name": "Анна", "known_for_department": "acting", "ids": {"trakt": 3, "slug": "anna"}}}] if q["query"] == "анна" else [],
        f"GET {API}/people/3/movies": {"cast": [{"characters": ["Она"], "movie": FILM}], "crew": {"directing": [{"jobs": ["Director"], "movie": FILM}]}},
    })
    with trakt(data, site) as port:
        session, view = sign_in(port, "discover")
        assert items(view, GRID)[0]["subtitle"] == "5 watching"
        assert titles(choose(port, session, view, "shows/popular"), GRID) == ["Шоу"]
        session, view = port.open("recommendations")
        view = tap(port, session, view, "Not Interested", "Фильм 🎬")
        assert "Not Recommended Any More" in notice(view) and titles(view, GRID) == ["Second"]
        assert titles(choose(port, session, view, "show"), GRID) == ["Шоу"]
        session, view = port.open("search-people")
        assert "Search Actors and Crew" in says(view)
        assert "No One Found" in says(port.search(session, "zz"))
        view = port.search(session, "анна")
        press(port, session, view, "Open in Trakt", "Анна")
        assert opened(port) == "https://trakt.tv/people/anna" and notes(view, "Анна") == ["acting"]
        view = press(port, session, view, "Movies", "Анна")
        assert [(i["title"], i["subtitle"]) for i in items(view, GRID)] == [("Фильм 🎬", "as Она · Director")]


def test_trakt_recovers(data):
    site = Trakt()
    site.table[f"GET {API}/movies/trending"] = [{"movie": FILM}]
    with trakt(data, site) as port:
        sign_in(port)
        _, view = fails_then_recovers(port, site, "discover", "invalid JSON")
        assert titles(view, GRID) == ["Фильм 🎬"]


# --- VueUse Functions -------------------------------------------------------------------------

VUEUSE = "GET cdn.jsdelivr.net/npm/@vueuse/metadata/index.json"


def vueuse():
    return Site({VUEUSE: {"functions": [
        {"name": "useMouse", "package": "core", "docs": "https://vueuse.org/core/useMouse/", "category": "Sensors", "description": "reactive mouse position"},
        {"name": "useOld", "package": "core", "docs": "https://vueuse.org/core/useOld/", "category": "Sensors", "deprecated": True},
        {"name": "useRouteQuery", "package": "router", "docs": "https://vueuse.org/router/useRouteQuery/", "category": "@Router", "alias": ["query"]},
        {"name": "inner", "internal": True}, {"name": "bad", "docs": "javascript:alert(1)"}]}})


def test_vueuse_functions_can_be_searched_opened_and_copied(data):
    site = vueuse()
    with drive(data, "vueuse-functions", site) as port:
        session, view = port.open("index")
        assert sections(view) == {"Sensors": ["useMouse", "useOld"], "@Router": ["useRouteQuery"]} and "Deprecated" in notes(view, "useOld")
        press(port, session, view, "Open Documentation", "useMouse")
        assert opened(port) == "https://vueuse.org/core/useMouse/"
        press(port, session, view, "Copy Link", "useRouteQuery")
        assert copied(port) == "https://vueuse.org/router/useRouteQuery/"
        assert titles(port.search(session, "MOUSE position")) == ["useMouse"]
        view = port.search(session, "нет такой 🎬")
        assert "No Matching Function" in says(view)
        port.open("index")
        assert len(site.calls) == 1
        press(port, session, view, "Refresh")
        assert len(site.calls) == 2


def test_vueuse_recovers(data):
    site = vueuse()
    with drive(data, "vueuse-functions", site) as port:
        _, view = fails_then_recovers(port, site, "index", "something unexpected")
        assert "useMouse" in titles(view)


if __name__ == "__main__":
    run(globals())
