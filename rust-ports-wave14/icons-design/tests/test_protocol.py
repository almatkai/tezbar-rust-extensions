"""Protocol tests for the icons-design lane. Run through tools/verify.py."""
import base64
import io
import json
from pathlib import Path
import struct
import sys
from urllib.parse import parse_qs, unquote
import zipfile
import zlib

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
COPY, PASTE = "host.clipboard.write", "host.clipboard.pasteText"
OPEN, REVEAL = "host.shell.open", "host.shell.reveal"
ICON = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M1 1h9v9z"/></svg>'
ODD = ["Привет мир", "🎨🎨", "'\"<&>\\", "x" * 5000]


class Site:
    """Answers by `host/path`. While `down` is set, every request gets that status instead."""

    def __init__(self, pages):
        self.pages, self.down, self.queries = pages, None, []

    def __call__(self, method, host, path, query, headers, body):
        self.queries.append((host + path, {k: v[-1] for k, v in parse_qs(query, keep_blank_values=True).items()},
                             {k.lower(): v for k, v in headers.items()}))
        if self.down:
            return self.down, "<html>down</html>"
        page = self.pages.get(host + unquote(path))
        if page is None:
            return 404, "not found"
        return page(query) if callable(page) else (200, page)


def start(slug, data, origin, **answers):
    """A port that may only copy, paste, open and show files, and whose home folder is a temporary one."""
    effects = {COPY: True, PASTE: True, OPEN: True, REVEAL: True}
    effects.update({"host." + name.replace("_", "."): value for name, value in answers.items()})
    return Port(BINS, LANE, slug, data, effects, origin, {"TEZBAR_PORT_FIXTURE_HOME": str(home(data))})


def home(data):
    return Path(data) / "home"


def saved(data):
    """Names and contents of the files in the temporary Downloads folder."""
    return {f.name: f.read_bytes() for f in (home(data) / "Downloads").glob("*")}


def tiles(view):
    return items(view, "Grid.Item")


def names(view):
    return titles(view, "Grid.Item")


def tile(view, title):
    return next(t for t in tiles(view) if t["title"] == title)


def picture(props):
    """The drawing of a tile in the light and the dark theme."""
    source = props["content"]["value"]["source"]
    pair = [source, source] if isinstance(source, str) else [source["light"], source["dark"]]
    return [base64.b64decode(uri.split(",", 1)[1]) if uri.startswith("data:") else uri for uri in pair]


def use(port, session, view, title, item=None, **values):
    return port.act(session, action(view, title, item), **values)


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
    return params.get("text", params.get("target", params.get("path")))


def markdown(view):
    return view["root"]["props"]["markdown"]


def facts(root):
    return {n["props"]["title"]: n["props"].get("text") for n in nodes(root) if n["type"].endswith("Metadata.Label")}


def fails_then_recovers(port, site, command, good, **options):
    """Opens a command while the service is down, then again when it answers."""
    for status in (503, 404, 429, 401, 200):
        site.down = status
        session, view = port.open(command, **options)
        assert "Could not load" in markdown(view), view
    site.down = None
    view = use(port, session, view, "Refresh")
    assert good(view), view
    site.down = 500
    kept = use(port, session, view, "Refresh")
    return session, view, kept


# ---------------------------------------------------------------- Figma Shortcuts


def test_figma_shortcuts(data):
    with start("figma-shortcuts", data, None) as port:
        session, view = port.open("search-shortcuts")
        rows = {row["id"]: row for row in items(view)}
        assert len(rows) > 150 and len(rows) == len(items(view)), len(rows)
        front = rows["Arrange/Bring to front"]
        assert front["accessories"] == [{"text": "Cmd+Alt+]"}], front
        use(port, session, view, "Copy Shortcut", front)
        assert last(port, COPY) == "Cmd+Alt+]"
        view = choose(port, session, view, "windows")
        front = next(row for row in items(view) if row["id"] == "Arrange/Bring to front")
        use(port, session, view, "Copy Shortcut", front)
        assert last(port, COPY) == "Ctrl+Shift+]"
        use(port, session, view, "Copy Name", front)
        assert last(port, COPY) == "Bring to front"
        _, view = port.open("search-shortcuts", preferences={"platform": "windows"})
        assert "Cmd" not in json.dumps(view)


# ---------------------------------------------------------------- Bootstrap Icons

SPRITE = "cdn.jsdelivr.net/npm/bootstrap-icons@1/bootstrap-icons.svg"


def bootstrap(*icons):
    symbols = "".join(f'<symbol class="bi" viewBox="0 0 16 16" id="{n}"><path d="M1 1h9v9z"/></symbol>' for n in icons)
    return Site({SPRITE: f'<svg xmlns="http://www.w3.org/2000/svg">{symbols}</svg>'})


def test_bootstrap_icons_copy_forms(data):
    with web(bootstrap("alarm", "house-fill", "house", *[f"icon-{n}" for n in range(500)])) as (origin, _):
        with start("bootstrap-icons", data, origin) as port:
            session, view = port.open("search-bootstrap-icons", preferences={"preferredCopyMethod": "iconFont"})
            assert len(names(view)) == 60 and view["root"]["props"]["__hasMore"] is True
            assert len(names(more(port, session))) == 120
            for text in ODD:
                assert not names(port.search(session, text))
            view = port.search(session, "house")
            assert names(view) == ["house", "house-fill"], names(view)
            icon = tile(view, "house")
            light, dark = picture(icon)
            assert b"M1 1h9v9z" in light and light != dark and b"currentColor" not in light
            assert icon["actionIds"][0] == action(view, "Copy Icon Font Tag", icon)
            for title, expected in [("Copy Icon Font Tag", '<i class="bi bi-house"></i>'), ("Copy Name", "house"),
                                    ("Copy Image Tag", 'src="/assets/icons/house.svg"'), ("Copy Sprite Markup", "bootstrap-icons.svg#house"),
                                    ("Copy SVG", 'class="bi bi-house" viewBox="0 0 16 16"><path d="M1 1h9v9z"/></svg>')]:
                use(port, session, view, title, icon)
                assert expected in last(port, COPY), last(port, COPY)


def test_bootstrap_icons_ai_suggestions(data):
    asked = []

    def ask(params):
        asked.append(params["prompt"])
        return "nothing useful" if len(asked) == 1 else '["bi-house", "castle", "alarm"]'

    with web(bootstrap("alarm", "house")) as (origin, _):
        with start("bootstrap-icons", data, origin, ai_ask=ask) as port:
            session, view = port.open("search-bootstrap-icons")
            assert "Suggest Icons with AI" not in [a["title"] for a in view["actions"]]
            view = port.search(session, "place to live")
            assert not names(view)
            port.act(session, action(view, "Suggest Icons with AI"), error="did not name any icon")
            view = use(port, session, view, "Suggest Icons with AI")
            assert names(view) == ["house", "alarm"] and "place to live" in asked[1]
            assert names(port.search(session, "")) == ["alarm", "house"]


def test_bootstrap_icons_recover(data):
    site = bootstrap("alarm")
    with web(site) as (origin, _):
        with start("bootstrap-icons", data, origin) as port:
            _, _, kept = fails_then_recovers(port, site, "search-bootstrap-icons", lambda v: names(v) == ["alarm"])
            assert names(kept) == ["alarm"] and "saved copy" in notice(kept), kept
        # The saved list is used without a request.
        with start("bootstrap-icons", data, origin) as port:
            asked = len(site.queries)
            _, view = port.open("search-bootstrap-icons")
            assert names(view) == ["alarm"] and len(site.queries) == asked


# ---------------------------------------------------------------- Lucide Animated

LUCIDE = {
    "raw.githubusercontent.com/pqoqubbw/icons/main/registry.json": {"items": [{"name": n} for n in ("heart", "heart-off", "airplane", "../x")]},
    "cdn.jsdelivr.net/npm/lucide-static@0/sprite.svg": '<svg><symbol id="heart"><path d="M7 7" /></symbol><symbol id="heart-off"><path d="M8 8" /></symbol></svg>',
    "lucide-animated.com/r/airplane.json": {"files": [{"content": 'x\n<motion.svg\n viewBox="0 0 24 24"><motion.path d="M5 5" /></motion.svg>'}]},
    "lucide-animated.com/r/heart.json": {"files": [{"content": "export { HeartIcon };"}]},
}


def test_lucide_animated(data):
    site = Site(dict(LUCIDE))
    with web(site) as (origin, _):
        with start("lucide-animated", data, origin) as port:
            session, view = port.open("search-icons")
            assert names(view) == ["airplane", "heart", "heart-off"]
            assert b'd="M5 5"' in picture(tile(view, "airplane"))[0] and b'd="M7 7"' in picture(tile(view, "heart"))[1]
            icon = tile(view, "heart")
            use(port, session, view, "Copy TSX Code", icon)
            assert last(port, COPY) == "export { HeartIcon };"
            use(port, session, view, "Copy pnpm Command", icon)
            assert last(port, COPY) == "pnpm dlx shadcn@latest add https://lucide-animated.com/r/heart.json"
            use(port, session, view, "Open in v0", icon)
            assert "heart" in last(port, OPEN) and last(port, OPEN).startswith("https://v0.dev/chat?")
            view = choose(port, session, view, "bun")
            use(port, session, view, "Copy bun Command", tile(view, "heart"))
            assert last(port, COPY).startswith("bunx --bun shadcn@latest add ")
            port.act(session, action(view, "Copy TSX Code", tile(view, "heart-off")), error="could not find")
            assert names(port.search(session, "off heart")) == ["heart-off"]
            _, view = port.open("search-icons")
            assert action(view, "Copy bun Command")


def test_lucide_animated_recovers(data):
    site = Site(dict(LUCIDE))
    with web(site) as (origin, _):
        with start("lucide-animated", data, origin) as port:
            _, _, kept = fails_then_recovers(port, site, "search-icons", lambda v: len(names(v)) == 3)
            assert len(names(kept)) == 3 and "saved copy" in notice(kept)


# ---------------------------------------------------------------- LobeHub Icons

LOBE = "raw.githubusercontent.com/lobehub/lobe-icons/refs/heads/master/packages/"


def lobe(**flags):
    return {"hasAvatar": False, "hasColor": False, "hasText": False, **flags}


def lobehub():
    contents = [
        {"id": "OpenAI", "title": "OpenAI", "fullTitle": "OpenAI", "group": "provider", "desc": "https://openai.com", "param": lobe(hasText=True, hasAvatar=True)},
        {"id": "Claude", "title": "Claude", "fullTitle": "Claude", "group": "model", "desc": "", "param": lobe(hasColor=True)},
    ]
    pages = {"cdn.jsdelivr.net/npm/@lobehub/icons@latest/es/toc.json": contents}
    for stem in ("openai", "openai-text", "claude"):
        pages[f"{LOBE}static-svg/icons/{stem}.svg"] = ICON
    pages[f"{LOBE}static-svg/icons/claude-color.svg"] = ICON.replace("<path", "<filter/><path")
    return Site(pages)


def test_lobehub_icons(data):
    with web(lobehub()) as (origin, _):
        with start("lobehub-icons", data, origin) as port:
            session, view = port.open("search-icons")
            assert names(view) == ["Claude", "OpenAI"]
            # An SVG that the app cannot draw is replaced by the PNG files.
            assert picture(tile(view, "Claude")) == [f"https://{LOBE}static-png/{t}/claude-color.png" for t in ("light", "dark")]
            icon = tile(view, "OpenAI")
            use(port, session, view, "Copy Component Name", icon)
            assert last(port, COPY) == "OpenAI"
            use(port, session, view, "Copy SVG", icon)
            assert last(port, COPY) == ICON
            use(port, session, view, "Paste SVG", icon)
            assert last(port, PASTE) == ICON
            use(port, session, view, "Copy PNG URL for Dark Theme", icon)
            assert last(port, COPY) == f"https://{LOBE}static-png/dark/openai.png"
            view = choose(port, session, view, "model")
            assert names(view) == ["Claude"]
            view = choose(port, session, view, "")
            view = use(port, session, view, "Show All Variants", tile(view, "OpenAI"))
            assert names(view) == ["Mono", "Text", "Avatar"]
            use(port, session, view, "Copy Avatar URL", tile(view, "Avatar"))
            assert last(port, COPY) == f"https://{LOBE}static-avatar/avatars/openai.webp"
            view = use(port, session, view, "Download SVG", tile(view, "Text"))
            assert notice(view) == "Saved openai-text.svg" and saved(data) == {"openai-text.svg": ICON.encode()}
            use(port, session, view, "Show Last Download")
            assert last(port, REVEAL).endswith("openai-text.svg")
            assert names(back(port, session, view)) == ["Claude", "OpenAI"]


def test_lobehub_icons_recover(data):
    site = lobehub()
    with web(site) as (origin, _):
        with start("lobehub-icons", data, origin) as port:
            fails_then_recovers(port, site, "search-icons", lambda v: names(v) == ["Claude", "OpenAI"])


# ---------------------------------------------------------------- Selfh.st Icons

SELFH = "cdn.jsdelivr.net/gh/selfhst/icons/"


def selfhst():
    yes = dict.fromkeys(("PNG", "WebP", "SVG", "Light"), "Yes")
    index = [{"Name": "Home Assistant", "Reference": "home-assistant", **yes, "Dark": "No", "Tags": "Automation"},
             {"Name": "Plex", "Reference": "plex", "PNG": "Yes", "WebP": "Yes", "SVG": "No", "Light": "No", "Dark": "No"}]
    pages = {"raw.githubusercontent.com/selfhst/icons/main/index.json": index}
    for file in ("svg/home-assistant-light.svg", "png/home-assistant.png", "png/plex.png"):
        pages[SELFH + file] = "file " + file
    return Site(pages)


def test_selfh_st_icons(data):
    with web(selfhst()) as (origin, _):
        with start("selfh-st-icons", data, origin) as port:
            session, view = port.open("icons")
            assert names(view) == ["Home Assistant", "Plex"]
            assert picture(tile(view, "Plex"))[0] == f"https://{SELFH}png/plex.png"
            view = use(port, session, view, "Download PNG", tile(view, "Plex"))
            view = use(port, session, view, "Download PNG", tile(view, "Plex"))
            assert set(saved(data)) == {"plex.png", "plex 2.png"} and "plex 2.png" in notice(view)
            view = choose(port, session, view, "light")
            assert picture(tile(view, "Home Assistant"))[0].endswith("home-assistant-light.png")
            assert picture(tile(view, "Plex"))[0].endswith("/plex.png")
            view = use(port, session, view, "Switch to WebP")
            use(port, session, view, "Copy WebP URL", tile(view, "Home Assistant"))
            assert last(port, COPY) == f"https://{SELFH}webp/home-assistant-light.webp"
            assert names(port.search(session, "homeassistant")) == ["Home Assistant"]
            view = port.search(session, "")
            view = use(port, session, view, "Show All Files", tile(view, "Home Assistant"))
            assert names(view) == ["PNG", "WebP", "SVG"] * 2
            view = use(port, session, view, "Download SVG", tiles(view)[-1])
            assert saved(data)["home-assistant-light.svg"] == b"file svg/home-assistant-light.svg"
            view = back(port, session, view)
            use(port, session, view, "Visit selfh.st")
            assert last(port, OPEN) == "https://selfh.st/icons/"


def test_selfh_st_icons_preferences(data):
    good = {"theme": "light", "defaultFormat": "svg", "downloadLocation": "~/Icons", "refreshInterval": "6"}
    with web(selfhst()) as (origin, _):
        with start("selfh-st-icons", data, origin) as port:
            session, view = port.open("icons")
            view = use(port, session, view, "Preferences")
            assert [f["value"] for f in items(view, "Form.Dropdown")] == ["system", "png"]
            save = action(view, "Save Preferences")
            port.act(session, save, error="refresh interval", **{**good, "refreshInterval": "0"})
            port.act(session, save, error="full path", **{**good, "downloadLocation": "Icons"})
            view = port.act(session, save, **good)
            assert notice(view) == "Preferences saved"
            use(port, session, view, "Download SVG", tile(view, "Home Assistant"))
            assert [f.name for f in (home(data) / "Icons").iterdir()] == ["home-assistant-light.svg"]
        with start("selfh-st-icons", data, origin) as port:
            _, view = port.open("icons")
            assert action(view, "Download SVG", tile(view, "Home Assistant"))


def test_selfh_st_icons_recover(data):
    site = selfhst()
    with web(site) as (origin, _):
        with start("selfh-st-icons", data, origin) as port:
            session, _, view = fails_then_recovers(port, site, "icons", lambda v: len(names(v)) == 2)
            port.act(session, action(view, "Download PNG"), error="having problems")
            assert not saved(data)


# ---------------------------------------------------------------- Sanity Icons


def sanity():
    icons = [("add", "AddIcon", ["plus"]), ("bookmark", "BookmarkIcon", ["save"]),
             ("bookmark-filled", "BookmarkFilledIcon", ["saved"]), ("star-filled", "StarFilledIcon", ["favourite"])]
    rows = [{"filename": f"{name}.svg", "namedExport": component, "tags": tags} for name, component, tags in icons]
    pages = {"ppsg7ml5.apicdn.sanity.io/v2024-01-01/data/query/icons": {"result": rows}}
    for name, _, _ in icons:
        pages[f"cdn.jsdelivr.net/gh/sanity-io/icons@main/packages/icons/export/{name}.svg"] = ICON.replace("currentColor", "#0D0E12")
    return Site(pages)


def test_sanity_icons(data):
    with web(sanity()) as (origin, _):
        with start("sanity-icons", data, origin) as port:
            session, view = port.open("index")
            assert names(view) == ["add", "bookmark", "star"]
            light, dark = picture(tile(view, "add"))
            assert light != dark and b"#0D0E12" not in light
            icon = tile(view, "bookmark")
            use(port, session, view, "Copy React Import", icon)
            assert last(port, COPY) == "import {BookmarkIcon} from '@sanity/icons/Bookmark'"
            use(port, session, view, "Copy Filled React Component Name", icon)
            assert last(port, COPY) == "BookmarkFilledIcon"
            use(port, session, view, "Copy Filled SVG", icon)
            assert last(port, COPY).startswith("<svg") and "#0D0E12" in last(port, COPY)
            view = use(port, session, view, "Download SVG", icon)
            assert list(saved(data)) == ["bookmark.svg"], saved(data)
            view = choose(port, session, view, "filled")
            assert names(view) == ["bookmark", "star"]
            view = choose(port, session, view, "outline")
            assert names(view) == ["add", "bookmark"]
            view = choose(port, session, view, "all")
            assert names(port.search(session, "plus")) == ["add"]


def test_sanity_icons_recover(data):
    site = sanity()
    with web(site) as (origin, _):
        with start("sanity-icons", data, origin) as port:
            fails_then_recovers(port, site, "index", lambda v: len(names(v)) == 3)


# ---------------------------------------------------------------- Soaring Symbols

SYMBOLS = "cdn.jsdelivr.net/npm/soaring-symbols@0.6.6/dist/"


def soaring():
    mark = {"color": True, "mono": True, "dark": True}
    airlines = [
        {"name": "Korean Air", "slug": "korean-air", "iata": "KE", "icao": "KAL", "callsign": "KOREAN AIR", "country": "KR",
         "alliance": "SkyTeam", "hubs": ["ICN"], "founded": 1962, "website": "https://www.koreanair.com", "flag_carrier": True,
         "business_model": "full-service", "assets": {"icon": mark, "logo": {"color": True}},
         "history": [{"since": 1984, "until": 2025, "name": "Korean Air", "assets": {"icon": {"color": True}}}]},
        {"name": "Jin Air", "slug": "jin-air", "iata": "LJ", "icao": "JNA", "country": "KR", "parent": "korean-air",
         "alliance_history": [{"alliance": "Old Alliance", "since": 2001}], "assets": {}},
        {"name": "Gone Air", "slug": "gone-air", "iata": "GG", "icao": "GON", "country": "SE", "alliance": "SkyTeam",
         "defunct": True, "ceased": 2010, "founded": 1990, "assets": {"icon": {"mono": True}}},
    ]
    alliances = [{"name": "SkyTeam", "slug": "skyteam", "founded": 2000, "website": "https://www.skyteam.com", "assets": {"icon": {"color": True}}},
                 {"name": "Old Alliance", "slug": "old", "defunct": True, "founded": 2001, "ceased": 2005, "assets": {}}]
    pages = {"data.jsdelivr.com/v1/packages/npm/soaring-symbols/resolved": {"version": "0.6.6"},
             SYMBOLS + "airlines.json": airlines, SYMBOLS + "alliances.json": alliances}
    files = ["airlines/korean-air/" + f for f in ("icon", "icon-mono", "icon-dark", "logo", "history/1984/icon")]
    for file in [*files, "airlines/gone-air/icon-mono", "alliances/skyteam/icon"]:
        pages[f"{SYMBOLS}{file}.svg"] = ICON.replace("M1 1", f"M{len(file)} 1")
    return Site(pages)


def test_soaring_symbols_airlines_and_assets(data):
    with web(soaring()) as (origin, _):
        with start("soaring-symbols", data, origin) as port:
            session, view = port.open("browse-airlines")
            assert names(view) == ["Korean Air", "Jin Air", "Gone Air"]
            assert picture(tile(view, "Korean Air"))[0] != picture(tile(view, "Korean Air"))[1]
            assert tile(view, "Gone Air")["subtitle"] == "GG, Ceased 2010"
            assert names(port.search(session, "ke")) == ["Korean Air"]
            assert names(port.search(session, "Sweden")) == ["Gone Air"]
            view = port.search(session, "")
            view = choose(port, session, view, "SkyTeam")
            assert [s["title"] for s in items(view, "Grid.Section")] == ["SkyTeam: 2 airlines", "Ceased while in SkyTeam"]
            view = use(port, session, view, "Show Assets", tile(view, "Korean Air"))
            assert names(view) == ["Color", "Color", "Monochrome", "Dark Background"], names(view)
            assert b"<rect" in picture(tile(view, "Dark Background"))[0]
            use(port, session, view, "Copy SVG", tile(view, "Monochrome"))
            assert last(port, COPY).startswith("<svg")
            view = choose(port, session, view, "1984")
            assert names(view) == ["Color"]
            view = use(port, session, view, "Download SVG", tiles(view)[0])
            assert list(saved(data)) == ["korean-air-1984-icon.svg"]
            use(port, session, view, "Open Website")
            assert last(port, OPEN) == "https://www.koreanair.com/"


def test_soaring_symbols_alliances(data):
    with web(soaring()) as (origin, _):
        with start("soaring-symbols", data, origin) as port:
            session, view = port.open("browse-alliances")
            assert [(t["title"], t["subtitle"]) for t in tiles(view)] == [
                ("SkyTeam", "2000, 1 airline"), ("Old Alliance", "2001\u20132005, 1 flew in it")]
            members = use(port, session, view, "Show Member Airlines", tile(view, "Old Alliance"))
            assert names(members) == ["Jin Air"]
            view = back(port, session, members)
            view = use(port, session, view, "Show Assets", tile(view, "SkyTeam"))
            assert names(view) == ["Color"]
            view = use(port, session, view, "Download SVG", tiles(view)[0])
            assert list(saved(data)) == ["skyteam-icon.svg"]


def test_soaring_symbols_airline_info(data):
    with web(soaring()) as (origin, _):
        with start("soaring-symbols", data, origin) as port:
            session, view = port.open("airline-info")
            assert view["root"]["props"]["isShowingDetail"] is True
            rows = [n for n in nodes(view["root"]) if n["type"] == "List.Item"]
            korean = facts(rows[0])
            assert (korean["IATA"], korean["Country"], korean["Founded"]) == ("KE", "South Korea", "1962"), korean
            assert facts(rows[2])["Operated"] == "1990\u20132010"
            assert "Part Of" in json.dumps(rows[1]) and "Subsidiaries" in json.dumps(rows[0])
            use(port, session, view, "Copy ICAO Code", rows[0]["props"])
            assert last(port, COPY) == "KAL"
            use(port, session, view, "Open Website", rows[0]["props"])
            assert last(port, OPEN) == "https://www.koreanair.com/"
            assert titles(port.search(session, "jna")) == ["Jin Air"]
            for text in ODD:
                assert not titles(port.search(session, text))


def test_soaring_symbols_recover(data):
    site = soaring()
    with web(site) as (origin, _):
        with start("soaring-symbols", data, origin) as port:
            _, _, kept = fails_then_recovers(port, site, "browse-airlines", lambda v: len(names(v)) == 3)
            assert len(names(kept)) == 3 and "saved copy" in notice(kept)


# ---------------------------------------------------------------- Fontshare


def font_file():
    """A minimal TrueType font: every character from space to ~ is a square."""
    def outline(size):
        points = [(0, 0), (0, size), (size, 0), (0, -size)]
        return (struct.pack(">hhhhh", 1, 0, 0, size, size) + struct.pack(">HH", 3, 0) + bytes([1] * 4)
                + b"".join(struct.pack(">h", x) for x, _ in points) + b"".join(struct.pack(">h", y) for _, y in points))

    glyphs = [outline(500), outline(600)]
    offsets = [0, len(glyphs[0]), len(glyphs[0]) + len(glyphs[1])]
    tables = {
        b"cmap": struct.pack(">HHHHI", 0, 1, 3, 1, 12) + struct.pack(">HHHHH", 6, 10 + 190, 0, 32, 95) + struct.pack(">95H", *[1] * 95),
        b"glyf": b"".join(glyphs),
        b"head": struct.pack(">IIIIHHQQhhhhHHhhh", 0x10000, 0x10000, 0, 0x5F0F3CF5, 0, 1000, 0, 0, 0, 0, 600, 600, 0, 8, 2, 1, 0),
        b"hhea": struct.pack(">IhhhHhhhhhhhhhhhH", 0x10000, 800, -200, 0, 700, 0, 0, 600, 1, 0, 0, 0, 0, 0, 0, 0, 2),
        b"hmtx": struct.pack(">HhHh", 550, 0, 650, 0),
        b"loca": struct.pack(">III", *offsets),
        b"maxp": struct.pack(">IHHHHHHHHHHHHHH", 0x10000, 2, 4, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    }
    directory, body = b"", b""
    for tag, content in sorted(tables.items()):
        directory += tag + struct.pack(">III", 0, 12 + 16 * len(tables) + len(body), len(content))
        body += content + b"\0" * (-len(content) % 4)
    return struct.pack(">IHHHH", 0x10000, len(tables), 64, 2, 48) + directory + body


def font_archive():
    out = io.BytesIO()
    with zipfile.ZipFile(out, "w") as archive:
        archive.writestr("Satoshi_Complete/Fonts/OTF/Satoshi-Regular.otf", "desktop")
        archive.writestr("Satoshi_Complete/Fonts/WEB/fonts/Satoshi-Regular.ttf", "web")
    return out.getvalue()


def fontshare(count=2):
    def style(name, number, file):
        return {"id": file, "default": number == 400, "is_italic": False, "is_variable": False, "file": f"//cdn.fontshare.com/wf/{file}",
                "weight": {"name": name, "number": number, "weight": number}}

    fonts = [{"id": "1", "name": "Satoshi", "slug": "satoshi", "category": "Sans", "license_type": "itf_ffl", "version": "1.0",
              "designers": [{"name": "Deni Anggara"}], "publisher": {"name": "ITF"}, "font_tags": [{"name": "Posters"}],
              "story": "<div>A <b>modern</b> font</div>", "languages": "Afar, Danish", "axes": [],
              "styles": [style("Regular", 400, "S4"), style("Bold", 700, "S7")]},
             {"id": "2", "name": "Zodiak", "slug": "zodiak", "category": "Serif", "license_type": "sil_ofl",
              "font_tags": [{"name": "poster"}], "styles": [style("Regular", 400, "Z4")]}]
    fonts += [{**fonts[1], "id": str(n), "name": f"Font {n}", "slug": f"font-{n}"} for n in range(3, count + 1)]

    def page(query):
        offset = int(parse_qs(query)["offset"][0])
        part = fonts[offset:offset + 100]
        return 200, {"fonts": part, "has_more": offset + len(part) < len(fonts)}

    def family(font, number, file):
        return {f"{font[0]}_font_family": {"id": font[1], "name": font[2], "slug": font[3]}, f"{font[0]}_font_size": 40,
                f"{font[0]}_font_style": style("Bold" if number == 700 else "Regular", number, file), f"{font[0]}_text": "Some text to read"}

    pair = {"id": "p1", **family(("headline", "2", "Zodiak", "zodiak"), 400, "Z4"), **family(("body", "1", "Satoshi", "satoshi"), 700, "S7")}
    own = {"id": "p2", **family(("headline", "1", "Satoshi", "satoshi"), 700, "S7"), **family(("body", "1", "Satoshi", "satoshi"), 400, "S4")}
    pages = {"api.fontshare.com/v2/fonts": page, "api.fontshare.com/v2/fonts/pairs": {"font_pairs": [pair, own], "has_more": False}}
    for file in ("S4", "S7", "Z4"):
        pages[f"cdn.fontshare.com/wf/{file}.ttf"] = font_file()
    zipped = {"Content-Disposition": 'attachment; filename="Satoshi_Complete.zip"'}
    pages["api.fontshare.com/v2/fonts/download/satoshi"] = lambda _: (200, font_archive(), zipped)
    pages["api.fontshare.com/v2/fonts/download/kit"] = font_archive()
    return Site(pages)


def test_fontshare_search_and_download(data):
    site = fontshare(130)
    with web(site) as (origin, _):
        with start("fontshare", data, origin) as port:
            session, view = port.open("search-fonts")
            assert len(names(view)) == 60 and names(view)[:2] == ["Satoshi", "Zodiak"]
            light, dark = picture(tile(view, "Satoshi"))
            assert b'fill="#1c1c1e"' in light and b"<path d=\"m" in light and light != dark
            assert names(port.search(session, "deni sans")) == ["Satoshi"]
            view = port.search(session, "")
            view = choose(port, session, view, "category:Sans")
            assert names(view) == ["Satoshi"]
            view = choose(port, session, view, "tag:poster")
            assert len(names(view)) == 60
            view = use(port, session, view, "Show as List")
            assert titles(view)[0] == "Satoshi" and items(view)[0]["accessories"] == [{"text": "Sans, 2 styles"}]
            view = use(port, session, view, "Show Details", items(view)[0])
            text = markdown(view)
            assert "A modern font" in text and "| Bold | 700 |" in text and "Danish" in text, text
            assert "data:image/svg+xml;base64," in text and facts(view["root"])["Publisher"] == "ITF"
            view = use(port, session, view, "Download Family")
            assert saved(data) == {"Satoshi_Complete.zip": font_archive()} and "Satoshi_Complete.zip" in notice(view)
            view = use(port, session, view, "Download Family")
            assert "Satoshi_Complete 2.zip" in saved(data)
            use(port, session, view, "Copy CSS Import")
            assert last(port, COPY) == "@import url('https://api.fontshare.com/v2/css?f[]=satoshi&display=swap');"
            use(port, session, view, "Copy Font Family CSS")
            assert last(port, COPY) == "font-family: 'Satoshi', sans-serif;"
            view = use(port, session, view, "Show Pairings")
            assert names(view) == ["Zodiak + Satoshi", "Satoshi Bold + Satoshi Regular"]
            # The layout is remembered.
            _, view = port.open("search-fonts")
            assert view["root"]["type"] == "List"


def test_fontshare_pairings(data):
    site = fontshare()
    with web(site) as (origin, _):
        with start("fontshare", data, origin) as port:
            session, view = port.open("search-pairings")
            assert names(view) == ["Zodiak + Satoshi", "Satoshi Bold + Satoshi Regular"]
            assert b"<path d=\"m" in picture(tiles(view)[0])[0]
            use(port, session, view, "Copy HTML Link", tiles(view)[0])
            assert "f[]=zodiak@400&f[]=satoshi@700&" in last(port, COPY)
            use(port, session, view, "Copy CSS Import", tiles(view)[1])
            assert "f[]=satoshi@700,400&" in last(port, COPY)
            view = port.search(session, "zodiak")
            assert names(view) == ["Zodiak + Satoshi"]
            view = use(port, session, view, "Show Details", tiles(view)[0])
            assert "data:image/svg+xml;base64," in markdown(view)
            view = use(port, session, view, "Download Pairing")
            assert list(saved(data)) == ["Zodiak + Satoshi.zip"]
            view = use(port, session, view, "Show Satoshi")
            assert markdown(view).startswith("# Satoshi")


def test_fontshare_preview_text(data):
    site = fontshare()
    with web(site) as (origin, _):
        with start("fontshare", data, origin) as port:
            _, view = port.open("preview-text")
            standard = picture(tile(view, "Satoshi"))[0]
            session, view = port.open("preview-text", arguments={"text": "Hello"})
            assert "Hello" in items(view, "Grid.Section")[0]["title"]
            assert picture(tile(view, "Satoshi"))[0] != standard
            form = use(port, session, view, "Edit Preview Text")
            assert items(form, "Form.TextField")[0]["value"] == "Hello"
            view = use(port, session, form, "Update Preview", text="Привет 🎨 " + "word " * 100)
            assert "Привет" in items(view, "Grid.Section")[0]["title"] and names(view) == ["Satoshi", "Zodiak"]
            view = use(port, session, view, "Show Details", tile(view, "Zodiak"))
            assert markdown(view).startswith("# Zodiak")


def test_fontshare_recovers(data):
    site = fontshare()
    with web(site) as (origin, _):
        with start("fontshare", data, origin) as port:
            session, _, view = fails_then_recovers(port, site, "search-fonts", lambda v: len(names(v)) == 2)
            port.act(session, action(view, "Download Family"), error="having problems")
            site.down = None
            site.pages["api.fontshare.com/v2/fonts/download/satoshi"] = "not a zip"
            port.act(session, action(view, "Download Family"), error="font archive")
            assert not saved(data)
            site.down = 503
            session, view = port.open("search-pairings")
            assert names(view), "pairings loaded with the fonts stay available"


if sys.platform == "darwin":
    def test_fontshare_installs_on_a_mac(data):
        with web(fontshare()) as (origin, _):
            with start("fontshare", data, origin) as port:
                session, view = port.open("search-fonts")
                view = use(port, session, view, "Install Family", tile(view, "Satoshi"))
                assert "Installed Satoshi" in notice(view)
                assert [f.name for f in (home(data) / "Library/Fonts").iterdir()] == ["Satoshi-Regular.otf"]


# ---------------------------------------------------------------- Noun Project

KEYS = {"apiKey": "my-key", "apiSecret": "TOP-SECRET-VALUE"}


def png_file():
    def chunk(kind, content):
        return struct.pack(">I", len(content)) + kind + content + struct.pack(">I", zlib.crc32(kind + content))
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 1, 1, 8, 4, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(b"\0\0\xff")) + chunk(b"IEND", b""))


def noun():
    def download(query):
        fields = {k: v[0] for k, v in parse_qs(query).items()}
        drawing = f'<?xml version="1.0"?><svg viewBox="0 0 1 1"><path fill-rule="evenodd" fill="#{fields["color"]}" d="M1"/></svg>'
        content = png_file() if fields["filetype"] == "png" else drawing.encode()
        return 200, {"base64_encoded_file": base64.b64encode(content).decode(), "content_type": "x"}

    def search(query):
        found = [] if "nothing" in query else [
            {"id": "77", "term": "House cat", "thumbnail_url": "https://static.thenounproject.com/png/77.png", "permalink": "/icon/house-cat-77/",
             "creator": {"name": "Ann"}, "collections": [{"name": "Pets", "permalink": "/collection/pets-1/"}]}, {"id": "../x"}]
        return 200, {"icons": found, "usage_limits": {"monthly": {"usage": 60, "limit": 100}}}

    return Site({"api.thenounproject.com/v2/icon": search, "api.thenounproject.com/v2/icon/77/download": download,
                 "static.thenounproject.com/png/77.png": png_file()})


def test_noun_project_copies_icons(data):
    images = []

    def image(params):
        images.append(Path(params["path"]).read_bytes())
        return True

    site = noun()
    with web(site) as (origin, _):
        with start("noun-project", data, origin, clipboard_writeImage=image) as port:
            session, view = port.open("index", preferences={**KEYS, "publicDomain": "1", "showUsage": "true"},
                                      arguments={"keyword": "кот & cat", "color": "FFFFFF", "customColor": "#1af"})
            address, query, headers = site.queries[0]
            assert query == {"query": "кот & cat", "limit_to_public_domain": "1"}, query
            assert headers["authorization"].startswith('OAuth oauth_consumer_key="my-key"') and "oauth_signature=" in headers["authorization"]
            assert names(view) == ["House cat", "#11AAFF", "60 of 100"]
            light, dark = picture(tile(view, "House cat"))
            assert light.startswith(b"\x89PNG") and light != dark
            assert b"#ffcc00" in picture(tile(view, "60 of 100"))[0]
            icon = tile(view, "House cat")
            use(port, session, view, "Copy Image", icon)
            assert images == [png_file()] and not list(Path(data).glob("*.png"))
            use(port, session, view, "Copy as Inline Image", icon)
            assert last(port, COPY) == f'<img src="data:image/png;base64,{base64.b64encode(png_file()).decode()}" alt="House cat" />'
            use(port, session, view, "Copy SVG", icon)
            assert last(port, COPY).startswith("<svg") and 'fill="#11AAFF"' in last(port, COPY)
            use(port, session, view, "Copy as React Component", icon)
            assert "function HouseCatIcon" in last(port, COPY) and 'fillRule="evenodd"' in last(port, COPY)
            use(port, session, view, "Copy as Vue Component", icon)
            assert last(port, COPY).startswith("<template>")
            use(port, session, view, "Open Collection Pets", icon)
            assert last(port, OPEN) == "https://thenounproject.com/collection/pets-1/"
            view = use(port, session, view, "Download SVG", icon)
            assert list(saved(data)) == ["House cat 77.svg"]
            searches = [q for q in site.queries if q[0].endswith("/v2/icon")]
            assert len(searches) == 1, "drawing again must not use up the monthly limit"
            assert "TOP-SECRET" not in json.dumps(view)


def test_noun_project_setup_and_wrong_input(data):
    site = noun()
    with web(site) as (origin, _):
        with start("noun-project", data, origin, settings_open=True) as port:
            session, view = port.open("index", arguments={"keyword": "cat"})
            assert "Add your Noun Project key" in markdown(view)
            use(port, session, view, "Open Settings")
            assert port.calls == [("host.settings.open", {"section": "extensions"})]
            _, view = port.open("index", preferences=KEYS, arguments={"keyword": "cat", "customColor": "синий"})
            assert "is not a color" in markdown(view) and not site.queries
            _, view = port.open("index", preferences=KEYS, arguments={"keyword": "nothing"})
            assert items(view, "Grid.EmptyView")[0]["title"] == "No icons found"


def test_noun_project_recovers(data):
    site = noun()
    with web(site) as (origin, _):
        with start("noun-project", data, origin) as port:
            _, view, kept = fails_then_recovers(port, site, "index", lambda v: "House cat" in names(v),
                                                preferences=KEYS, arguments={"keyword": "cat"})
            assert "Could not load" in markdown(kept) and "TOP-SECRET" not in json.dumps(kept)
    for file in Path(data).rglob("*"):
        assert not file.is_file() or b"TOP-SECRET" not in file.read_bytes(), file


# ---------------------------------------------------------------- Brandfetch

BRAND = {"bfApiKey": "TOP-SECRET-VALUE"}


def brandfetch():
    brand = {"name": "Nike", "domain": "nike.com", "description": "Shoes & more",
             "logos": [{"type": "logo", "theme": "dark", "formats": [{"src": "https://asset.brandfetch.io/a/logo.svg", "format": "svg", "size": 900}]}],
             "colors": [{"hex": "#e4002b", "type": "accent"}, {"hex": "javascript"}], "fonts": [{"name": "Futura", "type": "title"}]}
    found = [{"domain": "nike.com", "name": "Nike", "icon": "https://cdn.brandfetch.io/nike.webp", "verified": True}, {"domain": None}]
    return Site({"api.brandfetch.io/v2/search/nike": found, "api.brandfetch.io/v2/search/zzz": [],
                 "api.brandfetch.io/v2/brands/nike.com": brand, "asset.brandfetch.io/a/logo.svg": ICON})


def test_brand_fetch_search_and_download(data):
    site = brandfetch()
    preferences = {**BRAND, "downloadPath": "~/Brands"}
    with web(site) as (origin, _):
        with start("brand-fetch", data, origin) as port:
            session, view = port.open("index", preferences=preferences, arguments={"query": "nike"})
            assert titles(view) == ["Nike"] and items(view)[0]["accessories"] == [{"text": "Verified"}]
            assert "authorization" not in site.queries[0][2]
            view = use(port, session, view, "Show Brand Assets")
            assert names(view) == ["logo dark SVG", "#e4002b", "Futura"], names(view)
            assert site.queries[-1][2]["authorization"] == "Bearer TOP-SECRET-VALUE"
            view = use(port, session, view, "Download", tile(view, "logo dark SVG"))
            assert [f.name for f in (home(data) / "Brands").iterdir()] == ["Nike logo dark.svg"]
            use(port, session, view, "Copy Color", tile(view, "#e4002b"))
            assert last(port, COPY) == "#e4002b"
            use(port, session, view, "Copy Description")
            assert last(port, COPY) == "Shoes & more"
            use(port, session, view, "Open on Brandfetch")
            assert last(port, OPEN) == "https://brandfetch.com/nike.com"
            asked = len(site.queries)
            assert names(port.search(session, "accent")) == ["#e4002b"] and len(site.queries) == asked
            assert "TOP-SECRET" not in json.dumps(view)
            session, view = port.open("index", preferences=preferences, arguments={"query": "zzz"})
            assert items(view, "List.EmptyView")[0]["title"] == "No brands found"


def test_brand_fetch_address_without_a_key(data):
    with web(brandfetch()) as (origin, _):
        with start("brand-fetch", data, origin, settings_open=True) as port:
            session, view = port.open("index", arguments={"query": "https://www.nike.com/shoes"})
            assert "Add your Brandfetch key" in markdown(view)
            use(port, session, view, "Open Settings")
            assert port.calls[-1][0] == "host.settings.open"


def test_brand_fetch_recovers(data):
    site = brandfetch()
    with web(site) as (origin, _):
        with start("brand-fetch", data, origin) as port:
            site.down = 503
            session, view = port.open("index", preferences=BRAND, arguments={"query": "nikee"})
            assert items(view, "List.EmptyView")[0]["title"] == "Could not load the brands", view
            assert view["root"]["props"]["__hasServerSearch"] is True and view["root"]["props"]["searchText"] == "nikee", view
            site.down = None
            view = port.search(session, "nike")
            assert titles(view) == ["Nike"], view
            site.down = 500
            view = use(port, session, view, "Refresh")
            site.down = None
            assert titles(use(port, session, view, "Refresh")) == ["Nike"], "Refresh recovers"
            _, view, kept = fails_then_recovers(port, site, "index", lambda v: "Futura" in names(v), preferences=BRAND, arguments={"query": "nike.com"})
            assert "Could not load" in markdown(kept) and "TOP-SECRET" not in json.dumps(kept)
            site.down = None
            _, view = port.open("index", preferences=BRAND, arguments={"query": "unknown.example"})
            assert "does not know" in markdown(view)
    for file in Path(data).rglob("*"):
        assert not file.is_file() or b"TOP-SECRET" not in file.read_bytes(), file


if __name__ == "__main__":
    run(globals())
