"""Protocol tests for the design-tools lane. Run through tools/verify.py."""
import base64
import json
from pathlib import Path
import sys
from urllib.parse import parse_qs, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
COPY, PASTE, OPEN = "host.clipboard.write", "host.clipboard.pasteText", "host.shell.open"
CONFIRM = "host.dialog.confirm"
ODD = ["Привет мир", "🎨🎨", "'\"<&>\\", "x" * 5000]


class Site:
    """Answers by `host/path`. While `down` is set, every request gets that status instead."""

    def __init__(self, pages):
        self.pages, self.down, self.queries = pages, None, []

    def __call__(self, method, host, path, query, headers, body):
        address = host + unquote(path)
        self.queries.append((address, {k: v[-1] for k, v in parse_qs(query).items()}))
        if self.down:
            return self.down, "<html>down</html>"
        page = self.pages.get(address)
        if page is None:
            return 404, "not found"
        return page(self.queries[-1][1]) if callable(page) else (200, page)


def start(slug, data, origin=None, **answers):
    """A port that may only copy, paste and open links, plus what the test allows."""
    effects = {COPY: True, PASTE: True, OPEN: True}
    effects.update({"host." + name.replace("_", "."): value for name, value in answers.items()})
    return Port(BINS, LANE, slug, data, effects, origin)


def tiles(view):
    return items(view, "Grid.Item")


def names(view):
    return titles(view, "Grid.Item")


def tile(view, title):
    return next(t for t in tiles(view) if t["title"] == title)


def row(view, title):
    return next(r for r in items(view) if r["title"] == title)


def picture(source):
    """The drawing in the light and the dark theme."""
    source = source["source"]
    pair = [source, source] if isinstance(source, str) else [source["light"], source["dark"]]
    return [base64.b64decode(uri.split(",", 1)[1]).decode() for uri in pair]


def drawn(props):
    return picture(props["content"]["value"])


def use(port, session, view, label, item=None, **values):
    return port.act(session, action(view, label, item), **values)


def choose(port, session, view, value):
    accessory = view["root"]["props"]["searchBarAccessory"]
    known = [n["props"]["value"] for n in nodes(accessory) if n["type"] == "List.Dropdown.Item"]
    assert value in known, known
    return port.act(session, accessory["props"]["actionId"], value=value)


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def notice(reply):
    return " ".join(effect["title"] for effect in reply["effects"])


def last(port, method):
    """What the last host call asked for."""
    assert port.calls and port.calls[-1][0] == method, port.calls[-1:]
    params = port.calls[-1][1]
    return params.get("text", params.get("target"))


def copied(port, session, view, title, item=None):
    use(port, session, view, title, item)
    return last(port, COPY)


def markdown(view):
    return view["root"]["props"]["markdown"]


def fields(view):
    return {n["props"]["id"]: n["props"] for n in nodes(view["root"]) if n["type"].startswith("Form.") and "id" in n["props"]}


def empty(view):
    return [n["props"]["title"] for n in nodes(view["root"]) if n["type"].endswith("EmptyView")]


def fails_then_recovers(port, site, command, good, **options):
    """Opens a command while the service is down, then again when it answers."""
    for status in (503, 404, 429, 401, 200):
        site.down = status
        session, view = port.open(command, **options)
        assert "Could not load" in markdown(view), view
    site.down = None
    view = use(port, session, view, "Refresh")
    assert good(view), view
    # A later failure keeps what is already there.
    site.down = 500
    kept = use(port, session, view, "Refresh")
    assert good(kept) and "saved copy" in notice(kept), kept


# ---------------------------------------------------------------- Aspect Raytio


def test_aspect_raytio(data):
    answers = [0, 1, 1]
    with start("aspect-raytio", data, dialog_confirm=lambda _: {"response": answers.pop(0)}) as port:
        session, view = port.open("index")
        assert titles(view)[:2] == ["1920 × 1080", "1920 × 1440"] and len(titles(view)) == 5
        assert copied(port, session, view, "Copy Height: 1080") == "1080"
        assert copied(port, session, view, "Copy Full: 1920 × 1080") == "1920 × 1080"
        view = use(port, session, view, "Switch to Portrait")
        assert row(view, "1920 × 3413.33")["subtitle"] == "9:16"
        view = choose(port, session, use(port, session, view, "Switch to Landscape"), "Height")
        view = port.search(session, "1080,5")
        assert "1920.89 × 1080.5" in titles(view), titles(view)
        for text in ["0", "-5", *ODD]:
            assert empty(port.search(session, text)), text
        view = port.search(session, "100")
        form = use(port, session, view, "Create New Ratio")
        port.act(session, action(form, "Create"), width="16", height="ноль", error="greater than zero")
        view = use(port, session, form, "Create", width="2,5", height="1")
        assert notice(view) == "Ratio saved" and row(view, "250 × 100")["subtitle"] == "2.5:1"
        use(port, session, view, "Delete 2.5:1")
        assert "2.5:1" in port.calls[-1][1]["title"]
        # Cancelled, so the ratio is there after a restart.
    with start("aspect-raytio", data, dialog_confirm=lambda _: {"response": answers.pop(0)}) as port:
        session, view = port.open("index", arguments={"width": "", "height": "100"})
        assert "250 × 100" in titles(view)
        view = use(port, session, view, "Delete 2.5:1")
        assert len(titles(view)) == 5
        form = use(port, session, view, "Create New Ratio")
        view = use(port, session, form, "Create", width="5", height="4")
        view = use(port, session, view, "Delete All Custom Ratios")
        assert len(titles(view)) == 5 and [c[0] for c in port.calls] == [CONFIRM, CONFIRM]


def test_resize_from_dimensions(data):
    with start("aspect-raytio", data) as port:
        session, view = port.open("resize-from-dimensions", arguments={"original": "1000x800", "newSize": "500"})
        assert titles(view) == ["500×400", "625×500"]
        assert copied(port, session, view, "Copy Ratio: 5:4") == "5:4"
        use(port, session, view, "Paste Full: 625×500")
        assert last(port, PASTE) == "625×500"
        assert titles(port.search(session, "1920x1080 1280")) == ["1280×720", "2276×1280"]
        assert titles(port.search(session, "")) == ["5:4"]
        for text in ODD:
            assert titles(port.search(session, text)) == ["5:4"], text
        _, view = port.open("resize-from-dimensions", arguments={"original": "большой"})
        assert empty(view) == ["The original size is not valid"]


# ---------------------------------------------------------------- Catppuccin

PALETTE = "raw.githubusercontent.com/catppuccin/palette/main/palette.json"
API = "catppuccin.dvh.sh/"
OWN = "raw.githubusercontent.com/catppuccin/website/69e2f3ee385279ea34e84c2c42703ed997eab40c/src/icons/ports/"
PLAIN = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M1 1h9v9z"/></svg>'


def catppuccin():
    def color(order, name, value):
        r, g, b = (int(value[n:n + 2], 16) for n in (1, 3, 5))
        return {"name": name, "order": order, "hex": value, "rgb": {"r": r, "g": g, "b": b}, "hsl": {"h": 217.168, "s": 0.9187, "l": 0.759}}

    def flavor(name, base):
        return {"name": name, "colors": {"base": color(1, "Base", base), "blue": color(0, "Blue", "#89b4fa")}}

    port = {"key": "vscode", "name": "VSCode", "platform": ["linux", "windows"], "categories": [{"name": "Editors"}], "color": "blue",
            "icon": "vscode.svg", "repository": {"url": "https://github.com/catppuccin/vscode"},
            "links": [{"name": "Marketplace", "url": "https://marketplace.example/x"}]}
    second = [{"key": "emacs", "name": "Emacs", "platform": [], "categories": [], "color": "base", "icon": "gnuemacs", "is-archived": True},
              {"key": "odd", "name": "Проводник 🎨", "color": None, "icon": "../secret"}]
    style = {"key": "github", "name": "GitHub", "link": "https://www.github.com/", "categories": ["dev"], "color": "blue", "icon": "github",
             "current-maintainers": [{"name": "a"}], "note": "Turn on the dark theme"}

    def ports(query):
        first = query["page"] == "1"
        return 200, {"pagination": {"total_pages": 2}, "ports": [port] if first else second}

    return Site({
        PALETTE: {"version": "1", "latte": flavor("Latte", "#eff1f5"), "frappe": flavor("Frappé", "#303446"),
                  "macchiato": flavor("Macchiato", "#24273a"), "mocha": flavor("Mocha", "#1e1e2e")},
        API + "ports": ports,
        API + "userstyles": {"pagination": {"total_pages": 1}, "userstyles": [style]},
        OWN + "vscode.svg": PLAIN,
        "cdn.simpleicons.org/github/89b4fa": PLAIN,
    })


def test_catppuccin_palette(data):
    site = catppuccin()
    with web(site) as (origin, _):
        with start("catppuccin", data, origin) as port:
            session, view = port.open("search-palette", preferences={"gridSize": "5"})
            assert names(view) == ["Blue", "Base"] and view["root"]["props"]["columns"] == 5
            blue = tile(view, "Blue")
            assert blue["content"] == {"color": "#89b4fa"}
            for title, text in [("HEX", "#89b4fa"), ("RGB", "rgb(137, 180, 250)"), ("HSL", "hsl(217.17, 91.87%, 75.90%)"),
                                ("Name", "Blue"), ("Identifier", "blue")]:
                assert copied(port, session, view, f"Copy {title}", blue) == text
            view = choose(port, session, view, "all")
            assert names(view)[:3] == ["Latte Blue", "Latte Base", "Frappé Blue"] and len(names(view)) == 8
            assert names(port.search(session, "1E1E")) == ["Mocha Base"]
            for text in ODD:
                assert empty(port.search(session, text)), text
            # The choice stays until another flavor is preferred.
            assert len(names(port.open("search-palette")[1])) == 8
            _, view = port.open("search-palette", preferences={"flavor": "latte"})
            assert tile(view, "Base")["content"] == {"color": "#eff1f5"}


def test_catppuccin_ports(data):
    site = catppuccin()
    with web(site) as (origin, _):
        with start("catppuccin", data, origin) as port:
            session, view = port.open("search-ports")
            assert titles(view) == ["VSCode", "Emacs", "Проводник 🎨"], titles(view)
            code, emacs = row(view, "VSCode"), row(view, "Emacs")
            assert code["subtitle"] == "linux, windows" and code["accessories"] == [{"tag": "Editors"}]
            assert 'fill="#89b4fa"' in picture(code["icon"])[0]
            # An icon that the service no longer has becomes a dot in the color of the port.
            assert "#1e1e2e" in picture(emacs["icon"])[0] and emacs["accessories"] == [{"tag": "Archived"}]
            use(port, session, view, "Open Repository", code)
            assert last(port, OPEN) == "https://github.com/catppuccin/vscode"
            use(port, session, view, "Open Marketplace", code)
            assert last(port, OPEN) == "https://marketplace.example/x"
            use(port, session, view, "Open Repository", emacs)
            assert last(port, OPEN) == "https://github.com/catppuccin/emacs"
            assert not any("secret" in address for address, _ in site.queries)
            assert titles(port.search(session, "windows editors")) == ["VSCode"]
            assert titles(port.search(session, "ПРОВОДНИК")) == ["Проводник 🎨"]
            for text in ODD:
                assert empty(port.search(session, text)), text


def test_catppuccin_userstyles_and_docs(data):
    with web(catppuccin()) as (origin, _):
        with start("catppuccin", data, origin) as port:
            session, view = port.open("search-userstyles")
            style = row(view, "GitHub")
            assert style["accessories"] == [{"tag": "github.com"}, {"tag": "1 maintainer"}] and style["subtitle"] == "dev"
            use(port, session, view, "Open on GitHub", style)
            assert last(port, OPEN) == "https://github.com/catppuccin/userstyles/tree/main/styles/github"
            use(port, session, view, "Open Website", style)
            assert last(port, OPEN) == "https://www.github.com/"
            assert copied(port, session, view, "Copy Note", style) == "Turn on the dark theme"
            assert copied(port, session, view, "Copy Website Link", style) == "https://www.github.com/"
            _, reply = port.open("open-docs")
            assert last(port, OPEN) == "https://github.com/catppuccin/catppuccin/tree/main/docs" and reply["mode"] == "no-view"


def test_catppuccin_palette_recovers(data):
    site = catppuccin()
    with web(site) as (origin, _):
        with start("catppuccin", data, origin) as port:
            fails_then_recovers(port, site, "search-palette", lambda v: names(v) == ["Blue", "Base"])


def test_catppuccin_lists_recover(data):
    site = catppuccin()
    with web(site) as (origin, _):
        with start("catppuccin", data, origin) as port:
            fails_then_recovers(port, site, "search-ports", lambda v: len(titles(v)) == 3)
            fails_then_recovers(port, site, "search-userstyles", lambda v: titles(v) == ["GitHub"])


# ---------------------------------------------------------------- Color Studio Picker

STUDIO = "raw.githubusercontent.com/Automattic/color-studio/trunk/dist/colors.meta.json"


def studio():
    def color(name, value, **meta):
        return {"name": name, "value": value, "_meta": meta}

    return Site({STUDIO: {"version": "4", "colors": [
        [color("White", "#fff", special=True), color("Black", "#000", special=True)],
        [color("Blue 0", "#fbfcfe"), color("Blue 50", "#3858E9"), color("Blue", "#3858E9", alias=True)],
        [color("Red 50", "#d63638")],
    ]}})


def test_color_studio_picker(data):
    with web(studio()) as (origin, _):
        with start("color-studio-picker", data, origin, selection_read="") as port:
            session, view = port.open("index")
            assert titles(view) == ["White", "Black", "Blue 0", "Blue 50", "Red 50"]
            blue = row(view, "Blue 50")
            assert "#3858e9" in picture(blue["icon"])[0]
            reply = use(port, session, view, "Copy Color", blue)
            assert last(port, COPY) == "#3858e9" and "Blue 50" in notice(reply)
            assert copied(port, session, view, "Copy Name", blue) == "Blue 50"
            assert titles(choose(port, session, view, "Red")) == ["Red 50"]
            view = choose(port, session, view, "")
            assert titles(port.search(session, "#D636")) == ["Red 50"]
            for text in ODD:
                assert empty(port.search(session, text)), text
            assert titles(port.open("index", arguments={"color": "red"})[1]) == ["Red 50"]


def test_color_studio_picker_uses_a_selected_color(data):
    chosen = iter(["#fff", "a long letter to a friend", RuntimeError("no access")])
    with web(studio()) as (origin, _):
        with start("color-studio-picker", data, origin, selection_read=lambda _: next(chosen)) as port:
            assert titles(port.open("index")[1]) == ["White"]
            assert len(titles(port.open("index")[1])) == 5
            assert len(titles(port.open("index")[1])) == 5


def test_color_studio_picker_recovers(data):
    site = studio()
    with web(site) as (origin, _):
        with start("color-studio-picker", data, origin, selection_read="") as port:
            fails_then_recovers(port, site, "index", lambda v: len(titles(v)) == 5)


# ---------------------------------------------------------------- Convert Color


def test_covert_color(data):
    with start("covert-color", data) as port:
        session, view = port.open("index")
        assert empty(view) == ["Type a color"]
        view = port.search(session, "1E90FF")
        assert titles(view) == ["dodgerblue", "#1e90ff", "rgb(30, 144, 255)", "rgb(12%, 56%, 100%)", "hsl(210, 100%, 56%)"]
        assert copied(port, session, view, "Copy to Clipboard", items(view)[2]) == "rgb(30, 144, 255)"
        view = port.search(session, "orchid")
        assert view["root"]["children"][1]["props"]["title"] == "Named Colors"
        dark = row(view, "darkorchid")
        assert copied(port, session, view, "Copy to Clipboard", dark) == "darkorchid"
        view = use(port, session, view, "Convert This Color", dark)
        assert view["root"]["props"]["searchText"] == "darkorchid" and "#9932cc" in titles(view)
        for text in ODD:
            assert empty(port.search(session, text)) == ["This is not a color"], text
        _, view = port.open("index", arguments={"queryText": "rgb(255 0 0 / 50%)"})
        assert titles(view)[0] == "#ff000080"


# ---------------------------------------------------------------- CSS.GG

ICONS = "cdn.jsdelivr.net/npm/css.gg@2/icons/icons.json"
GLYPHS = "cdn.jsdelivr.net/npm/css.gg@2/glyphs/glyphs.json"


def css_gg(extra=0):
    def icon(name, tags):
        return {"name": name, "tags": tags, "css": ".x{}", "svg": f'<svg viewBox="0 0 24 24"><path d="{name}" fill="currentColor"/></svg>'}

    def category(slug, title, *symbols):
        return {"slug": slug, "title": title, "symbols": [{"name": n, "symbol": s} for n, s in symbols]}

    icons = {"chevron-down": icon("chevron-down", "arrows interface"), "add": [icon("add", "interface")]}
    icons.update({f"n{n}": icon(f"n{n}", "many") for n in range(extra)})
    categories = [category("math", "Math", ("Less-than sign", "<"), ("Infinity", "∞")),
                  category("featured", "Featured", ("Command key", "⌘"), ("Red heart", "❤️"))]
    return Site({ICONS: icons, GLYPHS: {"categories": {"category": categories}}})


def test_css_gg_icons(data):
    with web(css_gg(500)) as (origin, _):
        with start("css-gg", data, origin) as port:
            session, view = port.open("css-gg")
            assert [n["props"]["title"] for n in nodes(view["root"]) if n["type"] == "Grid.Section"] == ["Arrows", "Interface", "Many"]
            assert len(tiles(view)) == 60 and len(tiles(more(port, session))) == 120
            view = port.search(session, "down chevron")
            assert names(view) == ["chevron-down"] * 2 and [t["id"] for t in tiles(view)] == ["arrows/chevron-down", "interface/chevron-down"]
            icon = tiles(view)[0]
            light, dark = drawn(icon)
            assert 'd="chevron-down"' in light and light != dark
            svg = '<svg viewBox="0 0 24 24"><path d="chevron-down" fill="currentColor"/></svg>'
            assert copied(port, session, view, "Copy SVG", icon) == svg
            use(port, session, view, "Paste SVG", icon)
            assert last(port, PASTE) == svg
            use(port, session, view, "Open in Browser", icon)
            assert last(port, OPEN) == "https://css.gg/icon/chevron-down"
            for text in ODD:
                assert empty(port.search(session, text)), text
            view = port.search(session, "")
            assert names(choose(port, session, view, "interface")) == ["add", "chevron-down"]


def test_css_gg_glyphs(data):
    with web(css_gg()) as (origin, _):
        with start("css-gg", data, origin) as port:
            session, view = port.open("css-gg-glyphs")
            assert names(view) == ["Command key", "Red heart"]
            key = tile(view, "Command key")
            assert key["content"]["value"] == "⌘" and key["subtitle"] == "U+2318"
            assert copied(port, session, view, "Copy Symbol", key) == "⌘"
            assert copied(port, session, view, "Copy HTML Entity", key) == "&#x2318;"
            use(port, session, view, "Paste Symbol", tile(view, "Red heart"))
            assert last(port, PASTE) == "❤️"
            use(port, session, view, "Open Character Page", key)
            assert last(port, OPEN) == "https://www.compart.com/en/unicode/U+2318"
            # The word is in another category.
            assert names(port.search(session, "infinity")) == ["Infinity"]
            for text in ODD:
                assert empty(port.search(session, text)), text
            view = port.search(session, "")
            view = choose(port, session, view, "all")
            assert len(tiles(view)) == 4 and not tile(view, "Less-than sign")["content"]["value"].isascii()
            assert copied(port, session, view, "Copy Symbol", tile(view, "Less-than sign")) == "<"


def test_css_gg_recovers(data):
    site = css_gg()
    with web(site) as (origin, _):
        with start("css-gg", data, origin) as port:
            fails_then_recovers(port, site, "css-gg", lambda v: len(tiles(v)) == 3)
            fails_then_recovers(port, site, "css-gg-glyphs", lambda v: len(tiles(v)) == 2)


# ---------------------------------------------------------------- Dynamic Font Size


def test_dynamic_font_size(data):
    with start("dynamic-font-size", data) as port:
        session, view = port.open("index")
        form = {name: field.get("defaultValue", field.get("value")) for name, field in fields(view).items()}
        assert form == {"unit": "px", "minViewportWidth": "500", "maxViewportWidth": "1200", "minFontSize": "16", "maxFontSize": "48"}
        expected = "clamp(1rem, -0.4286rem + 4.5714vw, 3rem)"
        reply = port.act(session, action(view, "Generate and Copy"), **form)
        assert last(port, COPY) == expected and expected in notice(reply)
        view = port.act(session, action(view, "Convert Values to the Other Unit"), **form)
        changed = fields(view)
        assert changed["unit"]["value"] == "rem" and changed["minViewportWidth"]["value"] == "31.25"
        assert changed["minViewportWidth"]["replacementBase"] == "500" and changed["minViewportWidth"]["replacementId"]
        form = {name: field["value"] for name, field in changed.items()}
        port.act(session, action(view, "Generate and Copy"), **form)
        assert last(port, COPY) == expected
        for text in ["", "0", "-1", *ODD]:
            port.act(session, action(view, "Generate and Copy"), **{**form, "maxFontSize": text}, error="Maximum Font Size must be")
        port.act(session, action(view, "Generate and Copy"), **{**form, "maxViewportWidth": "2"}, error="greater than the minimum")
        assert len(port.calls) == 2


# ---------------------------------------------------------------- Easings


def test_easings(data):
    with start("easings", data) as port:
        session, view = port.open("index")
        assert len(tiles(view)) == 24
        sine = next(t for t in tiles(view) if t["id"] == "easeInOutSine")
        assert "<path" in drawn(sine)[0]
        for title, text in [("Copy Cubic Bezier Value", "cubic-bezier(0.445, 0.05, 0.55, 0.95);"), ("Copy Figma Easing Value", "0.445, 0.05, 0.55, 0.95"),
                            ("Copy Motion Basic Value", "easeInOutSine"), ("Copy Motion Custom Value", "cubicBezier(0.445, 0.05, 0.55, 0.95);")]:
            assert copied(port, session, view, title, sine) == text
        detail = use(port, session, view, "View Motion", sine)
        assert "X1: 0\\.445" in markdown(detail) and markdown(detail).count("data:image/svg+xml;base64,") == 2
        assert copied(port, session, detail, "Copy CSS Value") == "cubic-bezier(0.445, 0.05, 0.55, 0.95)"
        assert len(tiles(back(port, session, detail))) == 24
        assert [t["id"] for t in tiles(port.search(session, "out back"))] == ["easeInOutBack", "easeOutBack"]
        for text in ODD:
            assert empty(port.search(session, text)), text


def test_easings_add(data):
    answers = [0, 1]
    with start("easings", data, dialog_confirm=lambda _: {"response": answers.pop(0)}) as port:
        session, view = port.open("add")
        assert list(fields(view)) == ["title", "type", "value"]
        use(port, session, view, "Create Easings at easings.dev")
        assert last(port, OPEN) == "https://easings.dev/create"
        add = action(view, "Add Custom Easing")
        port.act(session, add, title="", type="in", value="0,0,1,1", error="title")
        for text in ["", "2,0,1,1", *ODD]:
            port.act(session, add, title="A", type="in", value=text, error="four numbers")
        done = port.act(session, add, title="Мягко 🎨", type="in", value="cubic-bezier(.1, 0, .9, 1)")
        assert notice(done) == "Saved Мягко 🎨" and copied(port, session, done, "Copy CSS Value") == "cubic-bezier(0.1, 0, 0.9, 1)"
        view = use(port, session, done, "Add Another Easing")
        view = port.act(session, fields(view)["type"]["actionId"], value="spring")
        assert list(fields(view)) == ["title", "type", "valueType", "value"]
        view = port.act(session, fields(view)["valueType"]["actionId"], value="raw")
        assert list(fields(view)) == ["title", "type", "valueType", "stiffness", "damping", "mass"]
        spring = {"title": "Bounce", "type": "spring", "valueType": "raw", "stiffness": "100", "damping": "10", "mass": "1"}
        port.act(session, action(view, "Add Custom Easing"), **{**spring, "damping": "нет"}, error="Damping must be")
        done = use(port, session, view, "Add Custom Easing", **spring)
        assert copied(port, session, done, "Copy Duration") == "1400ms"
        css = copied(port, session, done, "Copy CSS Value")
        assert css.startswith("linear(0 0%, ") and css.endswith(", 1 100%)")
        assert copied(port, session, done, "Copy Figma Value") == "mass: 1, stiffness: 100, damping: 10"

        session, view = port.open("index")
        assert names(view)[-2:] == ["Мягко 🎨", "Bounce"]
        own = tile(view, "Мягко 🎨")
        assert copied(port, session, view, "Copy Motion Value", own) == "cubicBezier(0.1, 0, 0.9, 1);"
        use(port, session, view, "Delete Custom Easing", own)
        assert port.calls[-1][0] == CONFIRM and "Мягко 🎨" in names(port.refresh(session))
        view = use(port, session, view, "Delete Custom Easing", own)
        assert names(view)[-1] == "Bounce" and "Мягко 🎨" not in names(view)
        assert names(port.search(session, "spring")) == ["Bounce"]


# ---------------------------------------------------------------- Golden Ratio


def test_golden_ratio(data):
    with start("golden-ratio", data) as port:
        session, view = port.open("golden-ratio")
        assert empty(view)
        view = port.search(session, "100")
        assert [r["subtitle"] for r in items(view)][:3] == ["61.80", "161.80", "38.20 + 61.80"]
        assert copied(port, session, view, "Copy Long Side") == "161.80"
        assert copied(port, session, view, "Copy Total") == "38.20, 61.80, 100"
        assert copied(port, session, view, "Copy SVG").startswith('<svg width="100.00" height="61.80"')
        for text in ["0", "-1", *ODD]:
            assert empty(port.search(session, text)), text
        session, _ = port.open("silver-ratio")
        view = port.search(session, "100")
        assert view["title"] == "Silver Ratio" and copied(port, session, view, "Copy Short Side") == "70.71"


# ---------------------------------------------------------------- Heroicons

HERO = "cdn.jsdelivr.net/npm/heroicons@2/"
LISTING = "data.jsdelivr.com/v1/packages/npm/heroicons"
OUTLINE = '<svg xmlns="http://www.w3.org/2000/svg" fill="none" viewBox="0 0 24 24" stroke-width="1.5" stroke="currentColor"><path d="M6 18"/></svg>\n'


def heroicons():
    files = ["/24/outline/x-mark.svg", "/24/solid/x-mark.svg", "/20/solid/bell-alert.svg", "/16/solid/x-mark.svg", "/README.md"]
    return Site({
        LISTING + "/resolved": {"version": "2.2.0"},
        LISTING + "@2.2.0": {"files": [{"name": name} for name in files]},
        HERO + "24/outline/x-mark.svg": OUTLINE,
        HERO + "24/solid/x-mark.svg": OUTLINE,
    })


def test_heroicons(data):
    site = heroicons()
    with web(site) as (origin, _):
        with start("heroicons", data, origin) as port:
            session, view = port.open("icons")
            assert [(t["title"], t["subtitle"]) for t in tiles(view)] == [("X Mark", "Outline"), ("X Mark", "Solid"), ("Bell Alert", "Mini")]
            icon, bell = tiles(view)[0], tiles(view)[2]
            light, dark = drawn(icon)
            assert "M6 18" in light and light != dark
            # A drawing that is not there leaves an empty frame, and its text can still be copied.
            assert "stroke-dasharray" in drawn(bell)[0]
            port.act(session, action(view, "Copy SVG", bell), error="could not find")
            assert copied(port, session, view, "Copy Vue Import", bell) == "import { BellAlertIcon } from '@heroicons/vue/20/solid'"
            assert copied(port, session, view, "Copy SVG", icon) == OUTLINE
            assert 'strokeWidth="1.5"' in copied(port, session, view, "Copy JSX", icon)
            assert copied(port, session, view, "Copy Name", icon) == "x-mark"
            use(port, session, view, "Paste React Import", icon)
            assert last(port, PASTE) == "import { XMarkIcon } from '@heroicons/react/24/outline'"
            assert icon["actionIds"][0] == action(view, "Paste JSX", icon) and icon["actionIds"][1] == action(view, "Paste SVG", icon)
            assert names(port.search(session, "alert")) == ["Bell Alert"]
            for text in ODD:
                assert empty(port.search(session, text)), text
            view = port.search(session, "")
            assert len(tiles(choose(port, session, view, "mini"))) == 1
            session, view = port.open("icons", preferences={"primaryAction": "copyName", "importTemplate": "%icon_name%"})
            assert names(view) == ["Bell Alert"]
            assert tiles(view)[0]["actionIds"][0] == action(view, "Copy Name")
            assert copied(port, session, view, "Copy React Import") == "BellAlertIcon"


def test_heroicons_recover(data):
    site = heroicons()
    with web(site) as (origin, _):
        with start("heroicons", data, origin) as port:
            fails_then_recovers(port, site, "icons", lambda v: len(tiles(v)) == 3)


# ---------------------------------------------------------------- MynaUI Icons

MYNA = "cdn.jsdelivr.net/npm/@mynaui/icons@0/meta.json"


def mynaui(extra=0):
    icons = {name: {"tags": tags, "regular": f'<path d="{name}"/>', "solid": f'<path d="{name}-solid"/>'}
             for name, tags in [("arrow-down", ["south"]), ("heart", ["love"]), *[(f"n{n}", []) for n in range(extra)]]}
    return Site({MYNA: icons})


def test_mynaui_icons(data):
    with web(mynaui(100)) as (origin, _):
        with start("mynaui-icons", data, origin) as port:
            session, view = port.open("index")
            assert len(tiles(view)) == 60 and len(tiles(more(port, session))) == 102
            view = port.search(session, "south")
            icon = tile(view, "arrow-down")
            assert 'd="arrow-down"' in drawn(icon)[0]
            svg = copied(port, session, view, "Copy SVG", icon)
            assert svg.startswith("<svg") and 'stroke-width="1.5"' in svg and svg.endswith('<path d="arrow-down"/></svg>')
            assert copied(port, session, view, "Copy Component Name", icon) == "<ArrowDown />"
            view = choose(port, session, view, "solid")
            icon = tile(view, "arrow-down")
            use(port, session, view, "Paste SVG", icon)
            assert last(port, PASTE).endswith('<path d="arrow-down-solid"/></svg>')
            use(port, session, view, "Open in Browser", icon)
            assert last(port, OPEN) == "https://mynaui.com/icons/arrow-down/solid"
            for text in ODD:
                view = port.search(session, text)
                assert empty(view), text
            use(port, session, view, "Request This Icon on GitHub")
            assert last(port, OPEN) == "https://github.com/praveenjuge/mynaui-icons/issues"
            # The style is remembered.
            assert "-solid" in drawn(tiles(port.open("index")[1])[0])[0]


def test_mynaui_icons_recover(data):
    site = mynaui()
    with web(site) as (origin, _):
        with start("mynaui-icons", data, origin) as port:
            fails_then_recovers(port, site, "index", lambda v: len(tiles(v)) == 2)


# ---------------------------------------------------------------- PX to Rem Converter


def test_px_to_rem_converter(data):
    with start("px-to-rem-converter", data) as port:
        session, view = port.open("index")
        assert titles(view) == ["1rem", "16px"]
        view = port.search(session, "24px")
        assert titles(view) == ["1.5rem", "384px"] and copied(port, session, view, "Copy 1.5rem") == "1.5rem"
        for text in ODD:
            assert empty(port.search(session, text)), text
        session, _ = port.open("index", preferences={"basePixel": "10"})
        assert titles(port.search(session, "2,5")) == ["0.25rem", "25px"]


# ---------------------------------------------------------------- Text Decorator

SEE, READ, WINDOW, LAUNCH = "host.selection.read", "host.clipboard.read", "host.window.visibility", "host.window.launchCommand"


def decorator(data, selected="", copied_text="", **answers):
    return start("text-decorator", data, selection_read=selected, clipboard_read=copied_text, window_visibility=True,
                 window_launchCommand=True, settings_open=True, **answers)


def test_decorate_text(data):
    with decorator(data, "Hello, мир 1") as port:
        _, reply = port.open("decorate-text")
        assert last_call(port, LAUNCH) == {"commandName": "decorate-text-with-font"} and reply["mode"] == "no-view"
        port.calls.clear()
        port.open("decorate-text", arguments={"font": "bold_serif"})
        # The window makes room first, so that the app behind it gives its selection.
        assert [c[0] for c in port.calls] == [WINDOW, SEE, PASTE] and port.calls[0][1] == {"visible": False}
        assert last(port, PASTE) == "𝐇𝐞𝐥𝐥𝐨, мир 𝟏"
        port.open("decorate-text", preferences={"actionAfterDecoration": "Copy"})
        assert last(port, COPY) == "𝐇𝐞𝐥𝐥𝐨, мир 𝟏"
        port.open("decorate-text", arguments={"font": "square"}, preferences={"fontFallback": False})
        assert last(port, PASTE) == "🄷ello, мир 1"


def last_call(port, method):
    assert port.calls[-1][0] == method, port.calls[-1]
    return port.calls[-1][1]


def test_undecorate_text(data):
    with decorator(data, "", "𝓗𝓲 ⓪ 🎨") as port:
        port.open("undecorate-text")
        assert [c[0] for c in port.calls] == [WINDOW, SEE, READ, PASTE] and last(port, PASTE) == "Hi 0 🎨"
    with decorator(data, RuntimeError("no access"), None) as port:
        for command, font in [("undecorate-text", {}), ("decorate-text", {"font": "script"})]:
            port.open(command, arguments=font, error="Select some text")
            assert last_call(port, WINDOW) == {"visible": True}
    with decorator(data, "x" * 300_000) as port:
        port.open("undecorate-text", error="too long")


def test_decorate_text_with_font(data):
    with decorator(data, "Hi") as port:
        session, view = port.open("decorate-text-with-font")
        assert len(tiles(view)) == 19 and view["root"]["props"]["columns"] == 7
        script = tile(view, "Script")
        assert script["subtitle"] == "ℋ𝒾" and script["content"]["value"] == "𝒜𝒶"
        reply = use(port, session, view, "Decorate Text", script)
        assert last(port, PASTE) == "ℋ𝒾" and "ℋ𝒾" in json.dumps(reply, ensure_ascii=False)
        # The other command now uses this font.
        port.open("decorate-text")
        assert last(port, PASTE) == "ℋ𝒾"
        assert names(port.search(session, "serif bold"))[:2] == ["Bold serif", "Bold italic serif"]
        for text in ODD:
            assert empty(port.search(session, text)), text
        view = port.search(session, "")
        use(port, session, view, "Open Settings")
        assert last_call(port, "host.settings.open") == {"section": "extensions"}
        session, view = port.open("decorate-text-with-font", preferences={"itemLayout": "List"})
        assert view["root"]["props"]["isShowingDetail"] is True and row(view, "Circle")
        details = [n["props"]["markdown"] for n in nodes(view["root"]) if n["type"] == "List.Item.Detail"]
        assert "ℋ𝒾" in details
        view = use(port, session, view, "Toggle Details")
        assert view["root"]["props"]["isShowingDetail"] is False
    with decorator(data) as port:
        session, view = port.open("decorate-text-with-font")
        port.act(session, action(view, "Decorate Text"), error="Select some text")
        assert PASTE not in [c[0] for c in port.calls]


# ---------------------------------------------------------------- Tints and Shades


def test_tints_and_shades(data):
    with start("tints-and-shades", data) as port:
        session, form = port.open("index")
        generate = action(form, "Generate Tints & Shades")
        port.act(session, generate, name=" ", hex="#1e90ff", error="name")
        for text in ["", "12345", *ODD]:
            port.act(session, generate, name="Blue", hex=text, error="hex value")
        view = port.act(session, generate, name="Синий", hex="1E90FF")
        assert len(tiles(view)) == 22 and notice(view)
        half = tile(view, "#8FC8FF")
        assert half["subtitle"] == "+50%" and half["content"] == {"color": "#8fc8ff"}
        assert copied(port, session, view, "Copy Hex Value", half) == "#8fc8ff"
        steps = json.loads(copied(port, session, view, "Copy JSON", half))["Синий"]
        assert steps["tints"]["0"] == "#ffffff" and steps["shades"]["100"] == "#000000" and len(steps["tints"]) == 11
        form = back(port, session, view)
        assert fields(form)["hex"]["defaultValue"] == "1E90FF"
        assert fields(port.open("index")[1])["name"]["defaultValue"] == "Синий"


if __name__ == "__main__":
    run(globals())
