"""Protocol tests for the design-tools-02 lane. Run through tools/verify.py.

Every request goes to a local server, every file is in a temporary folder, and every link, copy,
paste and question goes to this file. Nothing here can reach an account or the clipboard. The
drawings are made up; hashes of texts were printed by the code of the original extensions.
"""
import base64
from contextlib import contextmanager
from hashlib import sha256
import json
from pathlib import Path
import sys
import time
from urllib.parse import parse_qsl, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import MAC, FakeTools, Port, action, items, mac_only, nodes, run, titles, web, windows_only  # noqa: E402

BINS = sys.argv[1]
FILES = "GET raw.githubusercontent.com/raycast/extensions/e9f67c6b2c1a25a834ea6a3d2779f6bd25f12778/extensions"
LONG = "ж👋" * 3000


# --- helpers ----------------------------------------------------------------------------------

class Site:
    """Canned answers by "METHOD host/path". An answer is JSON data, a finished (status, body), or
    a function of (query, body, headers) that returns one of these."""

    def __init__(self, table):
        self.table, self.down, self.calls = table, None, []

    def __call__(self, method, host, path, query, headers, body):
        key = f"{method} {host}{unquote(path)}"
        query = dict(parse_qsl(query, keep_blank_values=True))
        headers = {name.lower(): value for name, value in headers.items()}
        self.calls.append((key, query, json.loads(body) if body else None, headers))
        if self.down:
            return self.down
        answer = self.table.get(key)
        if callable(answer):
            answer = answer(*self.calls[-1][1:])
        if answer is None:
            return 404, {"message": f"no {key}"}
        return answer if isinstance(answer, tuple) else (200, answer)

    def sent(self, part):
        return [call for call in self.calls if part in call[0]]


def lost(*_):
    """An answer that never arrives: the server closes the connection."""
    raise ConnectionError


@contextmanager
def drive(data, slug, site=None, secrets=(), effects=None, env=None, features=None):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret may
    be in a view, a host call or a file."""
    say = {"response": 1}
    host = {"host.shell.open": True, "host.clipboard.write": True, "host.settings.open": True, "host.clipboard.pasteText": True,
            "host.navigation.popToRoot": True, "host.dialog.confirm": lambda _: dict(say), **(effects or {})}
    with web(site or Site({})) as (origin, _):
        port = Port(BINS, LANE, slug, data, host, origin, env)
        if features is not None:
            port.features = features
        with port:
            port.say, replies, inner, current = say, [], port.request, {}

            def request(method, **params):
                session, pressed = params.get("sessionId"), (params.get("payload") or {}).get("actionId")
                # The extension ignores buttons of a view that was replaced, so a test must not press them.
                assert not pressed or f'"{pressed}"' in current[session], "this view was already replaced"
                reply = inner(method, **params)
                replies.append(reply)
                if isinstance(reply, dict) and reply.get("root"):
                    current[session] = json.dumps(reply)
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


ROWS = ("List.Item", "Grid.Item")


def rows(view):
    """The titles of all rows or tiles."""
    return [n["props"]["title"] for n in nodes(view["root"]) if n["type"] in ROWS]


def item(view, title):
    found = [n["props"] for n in nodes(view["root"]) if n["type"] in ROWS and n["props"]["title"] == title]
    assert found, f"No row {title!r} in {rows(view)[:50]}"
    return found[0]


def press(port, session, view, title, row=None, error=None, **values):
    return port.act(session, action(view, title, row and item(view, row)), error=error, **values)


def offers(view, row):
    """The titles of the actions of a row."""
    names = {a["id"]: a["title"] for a in view["actions"]}
    return [names[key] for key in item(view, row)["actionIds"]]


def notice(reply):
    return " ".join(effect.get("title") or "" for effect in reply.get("effects") or [])


def extras(view, row):
    return [extra["text"] for extra in item(view, row).get("accessories") or []]


def sections(view):
    return [n["props"]["title"] for n in nodes(view["root"]) if n["type"] in ("List.Section", "Grid.Section")]


def facts(view):
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(view["root"]) if n["type"].endswith("Metadata.Label")}


def tags(view):
    lists = [n for n in nodes(view["root"]) if n["type"].endswith("Metadata.TagList")]
    return {n["props"]["title"]: [tag["props"]["text"] for tag in n["children"]] for n in lists}


def says(view):
    """The text of an empty list or of a Detail."""
    root = view["root"]
    if root["type"] == "Detail":
        return root["props"]["markdown"].replace("\\", "")
    return " ".join(f"{e['title']} {e['description']}" for e in items(view, f"{root['type']}.EmptyView"))


def fields(view):
    assert view["root"]["type"] == "Form", view["root"]["type"]
    return {n["props"]["id"]: n["props"] for n in nodes(view["root"]) if n["props"].get("id")}


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def params_of(port, method):
    return [params for name, params in port.calls if name == method]


def opened(port):
    return [params["target"] if "target" in params else params["url"] for params in params_of(port, "host.shell.open")]


def copied(port):
    return params_of(port, "host.clipboard.write")[-1]["text"]


def menu(view):
    return view["root"]["props"]["searchBarAccessory"]


def choices(view):
    return [n["props"]["value"] for n in nodes(menu(view)) if n["type"] == "List.Dropdown.Item"]


def choose(port, session, view, value):
    """Uses the menu beside the search field."""
    assert value in choices(view), (value, choices(view))
    return port.act(session, menu(view)["props"]["actionId"], value=value)


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def has_more(view):
    return view["root"]["props"]["pagination"]["hasMore"]


def drawing(view, row, theme="light"):
    """The SVG of a tile."""
    content = item(view, row)["content"]
    content = content["value"] if isinstance(content, dict) else content
    address = content if isinstance(content, str) else content["source"][theme]
    assert address.startswith("data:image/svg+xml;base64,"), address[:80]
    return base64.b64decode(address.split(",", 1)[1]).decode()


def digest(text):
    return sha256(text.encode()).hexdigest()


def fails_then_recovers(port, site, command, search=None, **options):
    """Opens a command while the service is broken in several ways, then again when it works."""
    session = view = None
    for down, words in [((503, "<h1>down</h1>"), "HTTP 503"), ((200, "no json"), "cannot read"), ((429, {}, {"Retry-After": "60"}), "limits how often")]:
        site.down = down
        if session is None:
            session, view = port.open(command, **options)
            view = port.search(session, search) if search else view
        else:
            view = press(port, session, view, "Refresh")
        assert words in says(view) and not rows(view), (words, says(view))
        assert "<h1>" not in json.dumps(view)
    site.down = None
    return session, press(port, session, view, "Refresh")


# --- WordPress Icon Finder --------------------------------------------------------------------

WORDPRESS = """import type { Icon } from "./types";
export const iconsData = [
  { name: "add-card", path: '<path d="M1 1" />', keywords: ["card", "add"], minWidth: 0, minHeight: 0, width: 24, height: 24, },
  { name: "aspect-ratio", path: '<path d="M2 2" />', keywords: [], minWidth: 0, minHeight: -2, width: 16, height: 16, },
];
"""


def test_wordpress_icon_finder(data):
    site = Site({f"{FILES}/wordpress-icon-finder/src/icons.ts": WORDPRESS})
    with drive(data, "wordpress-icon-finder", site) as port:
        session, view = fails_then_recovers(port, site, "index")
        assert rows(view) == ["add card", "aspect ratio"] and item(view, "add card")["subtitle"] == "card, add"
        assert item(view, "add card")["keywords"] == ["card", "add"]
        assert 'fill="#1f2328"' in drawing(view, "add card") and 'fill="#f0f3f6"' in drawing(view, "add card", "dark")
        view = press(port, session, view, "Copy Icon", "add card")
        assert notice(view) == "add-card was copied to your clipboard"
        assert copied(port) == '<svg id="add card" xmlns="http://www.w3.org/2000/svg" width="24" height="24" fill="" viewBox="0 0 24 24" stroke-width="0.8"><path d="M1 1" /></svg>'
        press(port, session, view, "Copy Icon", "aspect ratio")
        assert 'viewBox="0 -2 16 16"' in copied(port)
        # The file is kept, so the next start needs no network.
        site.down = (503, "")
        assert len(rows(port.open("index")[1])) == 2


# --- Remix Icon -------------------------------------------------------------------------------

def remix(name):
    return f'<svg viewBox="0 0 24 24" fill="currentColor" xmlns="http://www.w3.org/2000/svg"><path d="M{len(name)} 1"/></svg>'


def test_remix_icon(data):
    many = [f"file-{n}-line" for n in range(150)]
    groups = {"Arrows": ["arrow-down-box-fill", "arrow-up-line"], "Health & Medical": ["heart-line", "up-pulse"], "Files": many}
    assets = f"{FILES}/remix-icon/assets"
    site = Site({f"{assets}/catalogue.json": {"categories": [{"name": name, "icons": icons} for name, icons in groups.items()]},
                 **{f"{assets}/icons-compressed/{name}.json": {icon: remix(icon) for icon in icons} for name, icons in groups.items()}})
    with drive(data, "remix-icon", site) as port:
        session, view = fails_then_recovers(port, site, "search")
        assert sections(view)[:3] == ["Arrows", "Health & Medical", "Files"] and len(rows(view)) == 96 and has_more(view)
        assert choices(view) == ["All", "Arrows", "Health & Medical", "Files"]
        view = more(port, session)
        assert len(rows(view)) == 154 and not has_more(view)
        assert 'fill="#1f2328"' in drawing(view, "heart-line") and 'fill="#f0f3f6"' in drawing(view, "heart-line", "dark")

        svg = remix("arrow-down-box-fill")
        for title, expected in [
            ("Copy SVG", svg),
            ("Copy React Component", '<RiArrowDownBoxFill size={24} color="currentColor" />'),
            ("Copy Data URI", "data:image/svg+xml;base64," + base64.b64encode(svg.encode()).decode()),
            ("Copy HTML Tag", '<i class="ri-arrow-down-box-fill"></i>'),
            ("Copy CDN Link", '<link href="https://cdn.jsdelivr.net/npm/remixicon@4.8.0/fonts/remixicon.css" rel="stylesheet"/>'),
            ("Copy NPM Install Command", "npm install remixicon --save"),
            ("Copy Import Statement", "import 'remixicon/fonts/remixicon.css';"),
        ]:
            view = press(port, session, view, title, "arrow-down-box-fill")
            assert copied(port) == expected and notice(view) == "Copied to Clipboard", title
        press(port, session, view, "Open Icon on Remix Icon Website", "heart-line")
        press(port, session, view, "Remix Icon GitHub Page", "heart-line")
        assert opened(port) == ["https://remixicon.com/icon/heart-line", "https://github.com/Remix-Design/RemixIcon"]
        # A copied icon is a recent one at once, and only once.
        assert sections(view)[0] == "Recent" and rows(view).count("arrow-down-box-fill") == 2 and "Recent" in choices(view)

        view = port.search(session, "UP")
        assert rows(view) == ["arrow-up-line", "up-pulse"]
        for odd in ["нет 👋", LONG, "../"]:
            assert "No Icons Found" in says(port.search(session, odd))
        view = port.search(session, "")
        view = choose(port, session, view, "Health & Medical")
        assert rows(view) == ["heart-line", "up-pulse"]
        session, view = port.open("search")
        assert rows(view) == ["heart-line", "up-pulse"] and menu(view)["props"]["value"] == "Health & Medical"
        view = choose(port, session, view, "Recent")
        assert rows(view) == ["arrow-down-box-fill"]


def test_remix_icon_missing_category(data):
    """A category that cannot be loaded leaves the menu, so another one can be chosen."""
    assets = f"{FILES}/remix-icon/assets"
    site = Site({f"{assets}/catalogue.json": {"categories": [{"name": "Arrows", "icons": ["a"]}, {"name": "Maps", "icons": ["b"]}]},
                 f"{assets}/icons-compressed/Arrows.json": {"a": remix("a")}})
    with drive(data, "remix-icon", site) as port:
        session, view = port.open("search")
        assert "HTTP 404" in says(view)
        view = choose(port, session, view, "Arrows")
        assert rows(view) == ["a"]


# --- Hugeicons UI -----------------------------------------------------------------------------

HUGE = '<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" fill="none"><path d="M1 1" stroke="currentColor" stroke-width="1.5" fill="#123abc" fill-rule="evenodd"/></svg>'
BLACK = HUGE.replace("currentColor", "#000000").replace("#123abc", "#000000")
META = f"{FILES}/hugeicons-ui/assets/hugeicons-metadata.json"
API = "GET api.hugeicons.com/v1"
KEY = "fixture-huge-key-1"


def huge_free():
    names = ["Home", "Home 01", "Smart Home", "Chromecast", *[f"Arrow {n:02}" for n in range(1, 41)]]
    entry = lambda name: {"name": name.replace(" ", "") + "Icon", "displayName": name, "svg": HUGE.replace("M1 1", f"M1 {len(name)}"), "reactComponent": "x"}  # noqa: E731
    return {entry(name)["name"]: entry(name) for name in names}


def huge(name):
    """The drawing of a free icon, in black."""
    return BLACK.replace("M1 1", f"M1 {len(name)}")


def test_hugeicons_free(data):
    site = Site({META: json.dumps(huge_free())})
    downloads = data / "Downloads"
    with drive(data / "store", "hugeicons-ui", site, env={"TEZBAR_PORT_FIXTURE_DOWNLOADS": str(downloads)}) as port:
        session, view = port.open("browse-hugeicons")
        assert "Type to search the free icons" in says(view) and not site.calls
        press(port, session, view, "Open Extension Settings")
        session, view = fails_then_recovers(port, site, "browse-hugeicons", search="home")
        assert rows(view) == ["home", "home-01", "smart-home"] and sections(view) == ["Search Results"]
        assert not site.sent("api.hugeicons.com"), "paid icons were asked for without a key"
        assert drawing(view, "home") == huge("Home") and 'stroke="#FFFFFF"' in drawing(view, "home", "dark")
        loaded = len(site.calls)
        view = port.search(session, "Arrow")
        assert len(rows(view)) == 30 and has_more(view) and len(site.calls) == loaded
        view = more(port, session)
        assert len(rows(view)) == 40 and not has_more(view) and len(set(rows(view))) == 40
        for odd in ["ж👋", LONG]:
            assert "No Icons Found" in says(port.search(session, odd))
        view = port.search(session, "home")

        svg = huge("Home 01")
        view = press(port, session, view, "Copy SVG", "home-01")
        assert copied(port) == svg and notice(view) == "Copied home-01 as SVG"
        view = press(port, session, view, "Copy React (JSX)", "home-01")
        inner = svg.replace("stroke-width", "strokeWidth").replace("fill-rule", "fillRule")
        assert copied(port) == f"const Home01Icon = (props) => (\n  {inner.replace('<svg', '<svg {...props}')}\n);\n\nexport default Home01Icon;"
        view = press(port, session, view, "Copy Vue (SFC)", "home-01")
        vue = svg.replace("<svg", '<svg v-bind="$attrs"')
        assert copied(port) == f"<template>\n  {vue}\n</template>\n\n<script>\nexport default {{\n  name: 'Home01Icon',\n  inheritAttrs: false\n}}\n</script>"
        view = press(port, session, view, "Copy Svelte", "home-01")
        svelte = svg.replace("<svg", "<svg {...$restProps} width={size} height={size}")
        assert copied(port) == f'<script>\n  export let size = 24;\n  export let color = "currentColor";\n</script>\n\n{svelte}'
        view = press(port, session, view, "Paste SVG", "home-01")
        assert params_of(port, "host.clipboard.pasteText") == [{"text": svg}]
        for name in ["home-01.svg", "home-01 (2).svg"]:
            view = press(port, session, view, "Download SVG", "home-01")
            assert notice(view) == f"Saved to Downloads/{name}" and (downloads / name).read_text() == svg
        assert ("Copy PNG" in offers(view, "home")) == MAC
        press(port, session, view, "Open on Hugeicons", "home-01")
        press(port, session, view, "Copy Icon Name", "home-01")
        assert opened(port) == ["https://hugeicons.com/icon/home-01"] and copied(port) == "home-01"

        view = press(port, session, view, "Red", "home")
        assert notice(view) == "Color: Red" and 'stroke="#FF3B30"' in json.dumps(base64.b64decode(item(view, "home")["content"]["value"].split(",")[1]).decode()).replace("\\", "")
        assert "Red ✓" in offers(view, "home")
        view = press(port, session, view, "Copy SVG", "home")
        assert copied(port) == huge("Home").replace("#000000", "#FF3B30")

        page = press(port, session, view, "View All Styles", "home")
        assert rows(page) == ["Stroke Rounded"] and sections(page) == ["Rounded"]
        large = press(port, session, page, "View Large Preview", "Stroke Rounded")
        assert "## Style: Stroke Rounded" in says(large) and "**Color:** Red" in says(large)
        large = press(port, session, large, "Copy React (JSX)")
        assert "const HomeStrokeRoundedIcon" in copied(port) and notice(large) == "Copied home-stroke-rounded as React JSX"
        large = press(port, session, large, "Auto")
        page = back(port, session, large)
        # The other screens take over the colour.
        assert "Auto" in page["title"] and "Auto ✓" in offers(page, "Stroke Rounded")
        view = back(port, session, page)
        assert rows(view) == ["home", "home-01", "smart-home"] and "Auto ✓" in offers(view, "home")

        view = choose(port, session, view, "style:solid-sharp")
        assert "No Solid Sharp Icons Found" in says(view) and "Hugeicons Pro" in says(view)
        view = choose(port, session, view, "style:stroke-rounded")
        assert len(rows(view)) == 3
        view = choose(port, session, view, "recent:Arrow")
        assert len(rows(view)) == 30 and view["root"]["props"]["searchText"] == "Arrow"
        assert not site.sent("api.hugeicons.com")


def test_hugeicons_folders(data):
    site = Site({META: json.dumps(huge_free())})
    with drive(data, "hugeicons-ui", site) as port:
        session, _ = port.open("browse-hugeicons")
        view = port.search(session, "home")
        view = press(port, session, view, "Add to Favorites", "home")
        assert notice(view) == "Added to Favorites" and "Favorites" in item(view, "home")["subtitle"]
        assert "Remove from Favorites" in offers(view, "home") and "Add to Favorites" in offers(view, "home-01")
        view = press(port, session, view, "Select Icon", "home-01")
        view = press(port, session, view, "Select Icon", "home")
        assert "Deselect Icon" in offers(view, "home") and "✓ Selected" in item(view, "home")["subtitle"]
        view = press(port, session, view, "Add 2 Selected to Favorites", "home")
        assert notice(view) == "Added 1 icon to Favorites" and "Select Icon" in offers(view, "home")
        view = press(port, session, view, "Select Icon", "home")
        view = press(port, session, view, "Add 1 Selected to Favorites", "home", error="Nothing New")
        view = press(port, session, view, "Deselect All", "home")
        view = press(port, session, view, "Select All Visible", "home")
        form = press(port, session, view, "Create New Folder with 3 Selected", "home")
        assert fields(form)["color"]["defaultValue"] == "Blue" and fields(form)["icon"]["defaultValue"] == "Folder"
        form = press(port, session, form, "Create Folder", name=" ", icon="Heart", color="Red", error="Check the Form")
        assert fields(form)["name"]["error"] == "Please enter a folder name" and fields(form)["icon"]["defaultValue"] == "Heart"
        form = press(port, session, form, "Create Folder", name="favorites", icon="Heart", color="Red", error="Check the Form")
        assert "already exists" in fields(form)["name"]["error"]
        view = press(port, session, form, "Create Folder", name="Мои 🎨", icon="Heart", color="Red")
        assert notice(view) == 'Created "Мои 🎨" and added 3 icons' and "Remove from Мои 🎨" in offers(view, "smart-home")
        view = press(port, session, view, "Remove from Мои 🎨", "smart-home")
        assert notice(view) == "Removed from folder"
        assert rows(port.open("browse-hugeicons")[1]) == ["home", "home-01"]  # the favorites, without a request

        session, view = port.open("bookmarks")
        assert sections(view) == ["Favorites (2) • Auto"] and choices(view)[0] == "favorites" and len(choices(view)) == 2
        assert "Delete Folder" not in offers(view, "home")
        assert rows(port.search(session, "01")) == ["home-01"] and "No Matches" in says(port.search(session, LONG))
        view = port.search(session, "")
        view = press(port, session, view, "Move to Мои 🎨", "home")
        assert notice(view) == "Moved to Мои 🎨" and rows(view) == ["home-01"]
        port.say["response"] = 0
        view = press(port, session, view, "Remove from Folder", "home-01")
        assert rows(view) == ["home-01"] and not notice(view)
        port.say["response"] = 1
        view = press(port, session, view, "Remove from Folder", "home-01")
        assert "No icons in Favorites" in says(view)
        view = choose(port, session, view, choices(view)[1])
        assert sections(view) == ["Мои 🎨 (2) • Auto"]
        view = press(port, session, view, "Copy SVG", "home")
        assert copied(port) == huge("Home") and notice(view) == "Copied home as SVG"
        large = press(port, session, view, "View Large Preview", "home")
        assert says(large).startswith("# home")
        view = back(port, session, press(port, session, large, "Green"))
        assert sections(view) == ["Мои 🎨 (2) • Green"]
        form = press(port, session, view, "Edit Folder", "home")
        assert fields(form)["name"]["defaultValue"] == "Мои 🎨" and fields(form)["color"]["defaultValue"] == "Red"
        view = press(port, session, form, "Save Changes", name="Work", icon="Box", color="Green")
        assert notice(view) == 'Updated "Work" folder' and sections(view) == ["Work (2) • Green"]
        # The folder that was open last is open again.
        session, view = port.open("bookmarks")
        assert sections(view) == ["Work (2) • Green"]
        view = press(port, session, view, "Delete Folder", "home")
        assert notice(view) == "Folder deleted" and "No icons in Favorites" in says(view) and len(choices(view)) == 1

        session, view = port.open("create-folder")
        done = press(port, session, view, "Create Folder", name="New", icon="nonsense", color="nonsense")
        assert done["mode"] == "no-view" and len(params_of(port, "host.navigation.popToRoot")) == 1
        assert len(choices(port.open("bookmarks")[1])) == 2


def test_hugeicons_preferences(data):
    with drive(data, "hugeicons-ui", secrets=[KEY]) as port:
        options = {"preferences": {"apiKey": KEY, "gridSize": "5", "quickAction": "copy-svg"}}
        session, view = port.open("preferences", **options)
        assert [item(view, row)["subtitle"] for row in ["Grid Size", "Default Icon Color", "Primary Search Action", "API Key"]] == ["Medium (5 columns)", "Auto", "Copy SVG", "Your key is set"]
        assert extras(view, "Primary Search Action") == ["Extension Default"] and offers(view, "Favorites") == []
        view = press(port, session, view, "Large (3 columns)", "Grid Size")
        assert notice(view) == "Grid size: Large (3 columns)"
        view = press(port, session, view, "Blue", "Default Icon Color")
        assert notice(view) == "Default color: Blue" and item(view, "Default Icon Color")["subtitle"] == "Blue"
        view = press(port, session, view, "Download SVG", "Primary Search Action")
        assert extras(view, "Primary Search Action") == ["Managed Here"]
        view = press(port, session, view, "Use Extension Default", "Primary Search Action")
        assert notice(view) == "Primary action: Copy SVG" and extras(view, "Primary Search Action") == ["Extension Default"]
        press(port, session, view, "Open Extension Settings", "API Key")
        assert len(params_of(port, "host.settings.open")) == 1
        form = press(port, session, view, "Create New Folder", "Create New Folder")
        view = press(port, session, form, "Create Folder", name="A", icon="Star", color="Blue")
        assert item(view, "A")["subtitle"] == "0 icons"
        port.say["response"] = 0
        view = press(port, session, view, "Delete Folder", "A")
        assert "A" in rows(view)
        port.say["response"] = 1
        view = press(port, session, view, "Delete Folder", "A")
        assert "A" not in rows(view)
        assert port.open("browse-hugeicons", **options)[1]["root"]["props"]["columns"] == 3


def test_hugeicons_pro(data):
    """The service is only asked with the key of the user, in headers and never in an address."""
    def allowed(headers):
        return headers.get("x-api-key") == KEY and headers.get("authorization") == f"Bearer {KEY}"

    def find(query, _, headers):
        if not allowed(headers):
            return 401, {}
        page = int(query["page"])
        found = [{"name": f"home-{page}-{n}", "category": "Buildings", "tags": "house, place", "styles": ["stroke-rounded", "bulk"] if n % 10 == 0 else ["stroke-rounded"]} for n in range(30)]
        return {"data": {"items": found, "meta": {"page": page, "total_pages": 4}}}

    def svg(query, _, headers):
        if not allowed(headers):
            return 403, {}
        style = query.get("style")
        if style and style not in ("stroke-rounded", "bulk-rounded", "stroke-standard"):
            return 400, {}
        return 200, HUGE.replace("M1 1", "M9 9") if style == "bulk-rounded" else HUGE

    site = Site({META: json.dumps(huge_free()), f"{API}/icons": find, **{f"{API}/icon/home-{page}-{n}/svg": svg for page in range(1, 5) for n in range(30)}})
    options = {"preferences": {"apiKey": KEY, "quickAction": "copy-svg"}}
    with drive(data, "hugeicons-ui", site, secrets=[KEY]) as port:
        session, view = fails_then_recovers(port, site, "browse-hugeicons", search="home", **options)
        # /search answered 404, so the older address was used.
        assert len(rows(view)) == 30 and has_more(view) and site.sent("/v1/icons") and not site.sent("hugeicons-metadata")
        assert not any(KEY in json.dumps(call[:3]) for call in site.calls)
        assert offers(view, "home-1-0")[:2] == ["Copy SVG", "View All Styles"] and offers(view, "home-1-0").count("Copy SVG") == 1
        press(port, session, view, "Copy SVG", "home-1-0")
        assert copied(port) == BLACK
        view = more(port, session)
        assert len(rows(view)) == 60
        # One of ten icons has this style: several pages are read for one page of tiles.
        view = choose(port, session, view, "style:bulk-rounded")
        assert len(rows(view)) == 12 and not has_more(view)
        view = press(port, session, view, "Copy React (JSX)", "home-4-20")
        assert "M9 9" in copied(port) and notice(view) == "Copied home-4-20-bulk-rounded as React JSX"
        page = press(port, session, view, "View All Styles", "home-1-0")
        # Styles that the service does not have are drawn in the usual one, and equal ones are shown once.
        assert rows(page) == ["Stroke Standard", "Bulk Rounded"], rows(page)
        assert item(page, "Stroke Standard")["subtitle"] == "+8 similar"

        site.table[f"{API}/icon/home-1-0/svg"] = (429, {}, {"Retry-After": "60"})
        # A wrong key leads to the free icons, and the screen says why.
        site.table[f"{API}/icons"] = (403, {})
        view = back(port, session, page)
        view = choose(port, session, view, "style:default")
        assert rows(view) == ["home", "home-01", "smart-home"]
        assert "refused" in next(n["props"]["subtitle"] for n in nodes(view["root"]) if n["type"] == "Grid.Section")
        site.table[f"{API}/icons"] = lost
        assert says(port.search(session, "arrow")) and not rows(port.search(session, "arrows"))


def test_hugeicons_damaged_bookmarks(data):
    """A file that cannot be read is reported and stays as it is."""
    with drive(data, "hugeicons-ui") as port:
        session, view = port.open("create-folder")
        press(port, session, view, "Create Folder", name="A", icon="Star", color="Blue")
        files = [file for file in data.rglob("*") if file.is_file() and b'"folders"' in file.read_bytes()]
        assert len(files) == 1, [str(file) for file in data.rglob("*")]
        file = files[0]
        file.write_text('{"folders": 5}')
        session, view = port.open("bookmarks")
        assert "damaged" in says(view), says(view)
        assert file.read_text() == '{"folders": 5}'


@mac_only
def test_hugeicons_png(data):
    tools = FakeTools(data, sips="open(sys.argv[sys.argv.index('--out') + 1], 'wb').write(b'PNG' + open(sys.argv[4], 'rb').read())")
    downloads, seen = data / "Downloads", []

    def image(params):
        seen.append(Path(params["path"]).read_bytes())
        return True
    site = Site({META: json.dumps(huge_free())})
    env = {**tools.env, "TEZBAR_PORT_FIXTURE_DOWNLOADS": str(downloads)}
    with drive(data / "store", "hugeicons-ui", site, effects={"host.clipboard.writeImage": image}, env=env) as port:
        session, _ = port.open("browse-hugeicons")
        view = port.search(session, "home")
        view = press(port, session, view, "Copy PNG", "home")
        assert notice(view) == "PNG copied to clipboard" and seen[0].startswith(b'PNG<svg xmlns="http://www.w3.org/2000/svg" width="256" height="256"')
        view = press(port, session, view, "Download PNG", "home")
        assert notice(view) == "Saved to Downloads/home.png" and (downloads / "home.png").read_bytes() == seen[0]
        assert tools.calls("sips")[0][1:4] == ["-s", "format", "png"]
        tools.put("sips", "sys.exit(1)")
        press(port, session, view, "Copy PNG", "home", error="Something Went Wrong")
        left = [file.name for file in (data / "store").rglob("*") if file.suffix in (".svg", ".png")]
        assert left == [], left


# --- Pinch SVG --------------------------------------------------------------------------------

SCALE = [0.5, 1, 1.5, 2, *range(3, 17), 32, 64]
# Of the twenty single blocks joined by "|", of the previews joined the same way, and of all in one.
BLOCKS = {
    ("8", True): ("9388bdc4905e354bcf4c90ff21b7dc2d1d128f69e16784728436712a7f6a4ef9", "05608f6ac653c738831f8a17a22a9676b88f937c795e814468afdae435fbbe29", "cc9b3bd84126c04994334a44fba5c3e62e6d234d67f02cf6dc38820ee76f4c51"),
    ("8", False): ("e0c6558eeab50a2080b6000fc01b4d33597df386f83231cad63ce2a53896c016", "4e604575a29e357ad30eb76fa169104c3a0a6814f986aa71c272822b5652a576", "9c618a7a3a66583004fcab5ee592529269e4888f73f5c999aea4f01b0d932b23"),
    ("5", True): ("5dcafff9e3269e63fe46e1ee3ebc96572daebb42bc0de5ec13c7c0db94c9530a", "2de660f510a87a7f391eddd7be44176140488db59b7387da6d04f43ac842bd82", "6a0c66bea89a6ed1d4e3c07462f3860c1fdfc0c7b6ab42862dbad69a3d784988"),
    ("5", False): ("0cc03b8d8df9df69cf6b4ba7d162142e6a1967be9c770a9fd072ee9b7b04ca47", "9aa9c92233679a6da21539c26b350b4459e2dfb078e96db6b4e8460e65f065f8", "76687800d14dead7fafd5fdc159db80ecae0c45a31bc9f388c2faec941be6146"),
}


def test_pinch_svg_grid(data):
    with drive(data, "pinch-svg") as port:
        session, view = port.open("grid")
        for (base, colourful), (raw, padded, whole) in BLOCKS.items():
            if menu(view)["props"]["value"] != base:
                view = choose(port, session, view, base)
            if ("Switch to Monocolored" in offers(view, rows(view)[0])) != colourful:
                view = press(port, session, view, "Switch to Monocolored" if not colourful else "Switch to Multicolored", rows(view)[0])
            names = [f"{int(base) * step:g}px" for step in SCALE]
            assert rows(view) == names
            assert digest("|".join(drawing(view, name) for name in names)) == padded, (base, colourful)
            blocks = []
            for name in names:
                view = press(port, session, view, "Copy SVG", name)
                blocks.append(copied(port))
            assert digest("|".join(blocks)) == raw, (base, colourful, blocks[:2])
            view = press(port, session, view, "Copy All SVGs", names[0])
            assert digest(copied(port)) == whole and notice(view) == "Combined SVG copied to clipboard!", (base, colourful)
        # The size of the grid is remembered, the colours are not.
        _, view = port.open("grid")
        assert rows(view)[0] == "2.5px" and "Switch to Monocolored" in offers(view, "2.5px")


def test_pinch_svg_custom_rectangle(data):
    expected = """
        <svg xmlns="http://www.w3.org/2000/svg" width="120" height="80" style="background-color: #ffffff">
          <rect x="2" y="2" width="116" height="76" fill="#FF000040" stroke="#FF0000" stroke-width="4" />
          <text x="50%" y="54%" dominant-baseline="middle" text-anchor="middle" font-family="Arial" font-size="14">120 x 80</text>
        </svg>
      """
    with drive(data, "pinch-svg") as port:
        _, reply = port.open("custom-rectangle", arguments={"width": "120", "height": "80"})
        assert reply["mode"] == "no-view" and copied(port) == expected and len(params_of(port, "host.clipboard.write")) == 1
        port.open("custom-rectangle", arguments={"width": " 24px", "height": "2"})
        assert 'width="20" height="-2"' in copied(port)
        for wrong in ["", "wide", "👋"]:
            port.open("custom-rectangle", arguments={"width": wrong, "height": "2"}, error="must be numbers")
        assert len(params_of(port, "host.clipboard.write")) == 2
    # An app that cannot go back to its start shows what was copied.
    with drive(data, "pinch-svg", features=[]) as port:
        _, view = port.open("custom-rectangle", arguments={"width": "120", "height": "80"})
        assert "SVG copied to clipboard!" in says(view) and copied(port) == expected


# --- WP-CLI -----------------------------------------------------------------------------------

def test_wp_cli_command_explorer(data):
    link = "https://developer.wordpress.org/cli/commands/cache/"
    commands = [{"command": "wp admin", "description": "Open /wp-admin/ in a browser.", "url": "https://developer.wordpress.org/cli/commands/admin/"},
                {"command": "wp cache", "description": "Works with the *cache*.", "url": link, "subcommands": [{"name": "add", "description": "Adds a value."}, {"name": "get", "description": "Gets a value."}]}]
    site = Site({f"{FILES}/wp-cli-command-explorer/src/wpcli-commands.json": commands})
    with drive(data, "wp-cli-command-explorer", site) as port:
        session, view = fails_then_recovers(port, site, "wpcli")
        assert rows(view) == ["wp admin", "wp cache"] and extras(view, "wp cache") == ["2 subcommands"] and extras(view, "wp admin") == []
        press(port, session, view, "Copy Command", "wp cache")
        assert copied(port) == "wp cache"
        press(port, session, view, "Open Documentation", "wp cache")
        assert opened(port) == [link]
        page = press(port, session, view, "Show Details", "wp admin")
        assert "wp admin --help" in says(page) and "Subcommand" not in says(page)
        view = back(port, session, page)
        subs = press(port, session, view, "Show Subcommands", "wp cache")
        assert rows(subs) == ["wp cache", "wp cache add", "wp cache get"] and sections(subs) == ["Subcommands"]
        page = press(port, session, subs, "Show Details", "wp cache")
        assert "2 Subcommands" in says(page) and "**get**: Gets a value." in says(page)
        subs = back(port, session, page)
        page = press(port, session, subs, "Show Details", "wp cache add")
        assert "Belongs to:** wp cache" in says(page)
        for title, expected in [
            ("Copy Command", "wp cache add"), ("Copy with Help Flag", "wp cache add --help"), ("Copy Example Code", "# Adds a value.\nwp cache add"),
            ("Copy Usage Examples", "# Adds a value.\n# Basic usage\nwp cache add\n\n# Get help\nwp cache add --help"),
        ]:
            press(port, session, page, title)
            assert copied(port) == expected, title


# --- Speedcubing ------------------------------------------------------------------------------

def test_speedcubing(data):
    with drive(data, "speedcubing") as port:
        for command, cases, groups in [("four-look-last-layer", 16, 4), ("orientation-of-the-last-layer", 57, 15), ("permutation-of-the-last-layer", 21, 3), ("notation", 36, 6)]:
            _, view = port.open(command)
            assert (len(rows(view)), len(sections(view))) == (cases, groups), command
            pictures = [n["props"]["content"] for n in nodes(view["root"]) if n["type"] == "Grid.Item"]
            pictures = [content if isinstance(content, str) else content["value"] for content in pictures]
            assert len(set(pictures)) == cases and all(address.startswith("https://raw.githubusercontent.com/raycast/extensions/") for address in pictures)
        session, view = port.open("four-look-last-layer")
        moves = "f ( R U R' U' ) f'"
        assert item(view, moves)["keywords"] == ["L-Shape"]
        page = press(port, session, view, "View Case", moves)
        assert "# L-Shape" in says(page) and "#### Alternative Algorithms" in says(page) and "F ( U R U' R' ) F'" in says(page)
        press(port, session, page, "Copy Algorithm")
        assert copied(port) == moves
        notation = press(port, session, page, "View Notation")
        assert "Fw / f" in rows(notation) and item(notation, "F'")["content"].endswith("/F%27.png")
        press(port, session, notation, "Copy Notation", "Fw / f")
        assert copied(port) == "Fw / f"
        page = back(port, session, notation)
        assert rows(back(port, session, page))[0] == "F ( R U R' U' ) F' f ( R U R' U' ) f'"


# --- Lotus ------------------------------------------------------------------------------------

SCRY = "GET api.scryfall.com"


def card(name, **more):
    return {"id": f"id-{name}", "name": name, "set": "tst", "set_name": "Test Set", "type_line": "Creature — Bear", "mana_cost": "{2}{G}", "cmc": 3.0, "power": "2", "toughness": "2",
            "oracle_text": "Trample\n{T}: Add {G}.", "flavor_text": "It *growls*.", "keywords": ["Trample"], "produced_mana": ["G"], "rarity": "mythic", "collector_number": "7a", "artist": "Аня",
            "scryfall_uri": f"https://scryfall.com/card/tst/{name[:3]}", "rulings_uri": f"https://api.scryfall.com/cards/{name[:3]}/rulings", "prices": {"usd": "0.25", "usd_foil": None},
            "image_uris": {"normal": f"https://cards.scryfall.io/normal/{name[:3]}.jpg", "large": f"https://cards.scryfall.io/large/{name[:3]}.jpg", "png": "https://cards.scryfall.io/png/x.png"}, **more}


def test_lotus_search(data):
    sent = []

    def find(query, _, headers):
        sent.append(time.monotonic())
        assert headers["accept"].startswith("application/json") and "tezbar" in headers["user-agent"].lower() and "@" not in headers["user-agent"]
        if query["q"] == "t:":
            return 400, {"object": "error", "details": "Your search is not complete."}
        if query["q"] not in ("bear", "s:tst"):
            return 404, {"object": "error", "details": "No cards found."}
        page = int(query["page"])
        return {"data": [card(f"Bear {page}-{n}") for n in range(3)] + [{"name": ""}], "has_more": page < 2}
    site = Site({f"{SCRY}/cards/search": find, f"{SCRY}/cards/Bea/rulings": {"data": [{"published_at": "2020-01-02", "comment": "It is a [bear]."}]}})
    with drive(data, "lotus-mtg-companion", site) as port:
        session, view = port.open("searchCards")
        assert "Search for Cards" in says(view) and not site.calls
        session, view = fails_then_recovers(port, site, "searchCards", search="bear")
        assert rows(view) == ["Bear 1-0", "Bear 1-1", "Bear 1-2"] and has_more(view)
        view = more(port, session)
        assert len(rows(view)) == 6 and not has_more(view)
        assert min(later - earlier for earlier, later in zip(sent, sent[1:])) > 0.45, "Scryfall wants 500 ms between searches"
        assert view["root"]["props"]["columns"] == 4
        view = choose(port, session, view, "5")
        assert view["root"]["props"]["columns"] == 5
        press(port, session, view, "Copy Card for Scryfall Slackbot", "Bear 1-1")
        assert copied(port) == "[[Bear 1-1]]"
        press(port, session, view, "Copy Card Name", "Bear 1-1")
        press(port, session, view, "Open in Browser", "Bear 1-1")
        assert copied(port) == "Bear 1-1" and opened(port) == ["https://scryfall.com/card/tst/Bea"]
        page = press(port, session, view, "View Card Details", "Bear 1-1")
        for part in ["https://cards.scryfall.io/large/Bea.jpg", "Trample", "{T}: Add {G}.", "It *growls*.", "### Rulings", "2020-01-02", "It is a [bear]."]:
            assert part in says(page), (part, says(page))
        assert facts(page) == {"Name": "Bear 1-1", "Type": "Creature — Bear", "CMC": "3", "Power": "2", "Toughness": "2", "Set": "Test Set", "Collector Number": "7a", "Artist": "Аня"}
        assert tags(page) == {"Mana": ["2", "G"], "Produced Mana": ["G"], "Keywords": ["Trample"], "Rarity": ["Mythic"], "Prices": ["$0.25"]}
        view = press(port, session, page, "View All Cards in Set")
        assert site.calls[-1][1]["q"] == "s:tst" and view["root"]["props"]["searchText"] == "s:tst"
        back(port, session, view)
        # Opened cards are kept for the empty search, the newest first and each one once.
        session, view = port.open("searchCards")
        assert rows(view) == ["Bear 1-1"] and sections(view) == ["Recently searched cards"] and view["root"]["props"]["columns"] == 5
        assert "No cards found" in says(port.search(session, "nothing 👋")) and "not complete" in says(port.search(session, "t:"))
        port.search(session, LONG)


def test_lotus_random(data):
    faces = [{"name": "Day", "mana_cost": "{W}{U/R}", "oracle_text": "Fly.", "artist": "Ann"}, {"name": "Night", "oracle_text": "Hide."}]
    pair = {key: value for key, value in card("Day // Night", card_faces=faces).items() if key not in ("oracle_text", "mana_cost", "artist", "flavor_text")}
    cards = [card("One"), pair]
    site = Site({f"{SCRY}/cards/random": lambda *_: cards[0], f"{SCRY}/cards/One/rulings": lambda *_: (503, "")})
    with drive(data, "lotus-mtg-companion", site) as port:
        session, view = fails_then_recovers(port, site, "viewRandomCard")
        # Rulings are an extra; the card is shown without them.
        assert facts(view)["Name"] == "One" and "rulings could not be loaded" in says(view) and "### Rulings" not in says(view)
        cards[0] = pair
        view = press(port, session, view, "Show Another Card")
        assert facts(view)["Artist (Day)"] == "Ann" and tags(view)["Mana (Day)"] == ["W", "U/R"] and "**Night**" in says(view)
        site.table[f"{SCRY}/cards/random"] = lost
        assert "No Connection" in says(press(port, session, view, "Show Another Card"))


def test_lotus_sets(data):
    sets = [{"name": f"Set {n}", "code": f"s{n}", "card_count": n, "released_at": "2020-01-01", "icon_svg_uri": f"https://svgs.scryfall.io/sets/s{n}.svg"} for n in range(150)]
    site = Site({f"{SCRY}/sets": {"data": sets}, f"{SCRY}/cards/search": {"data": [card("Bear")], "has_more": False}})
    with drive(data, "lotus-mtg-companion", site) as port:
        session, view = fails_then_recovers(port, site, "searchSets")
        assert len(rows(view)) == 100 and has_more(view)
        assert item(view, "Set 7")["subtitle"] == "7 cards" and extras(view, "Set 7") == ["Code: s7", "Release: 2020-01-01"]
        view = more(port, session)
        assert len(rows(view)) == 150 and not has_more(view)
        view = port.search(session, "S149 set")
        assert rows(view) == ["Set 149"] and len(site.sent("/sets")) == 4  # three failures and one answer
        cards = press(port, session, view, "View Cards in Set", "Set 149")
        assert rows(cards) == ["Bear"] and site.calls[-1][1]["q"] == "s:s149"
        assert rows(back(port, session, cards)) == ["Set 149"]
        assert "No Sets Found" in says(port.search(session, LONG))


# --- Thingiverse ------------------------------------------------------------------------------

def test_thingiverse(data):
    token, base = "fixture-thing-token", "GET api.thingiverse.com"

    def find(query, _, headers):
        if headers.get("authorization") != f"Bearer {token}":
            return 401, {"error": "Unauthorized"}
        assert (query["type"], query["per_page"], query["sort"]) == ("things", "50", "popular") and headers["accept"] == "application/json"
        first = (int(query["page"]) - 1) * 49  # the last thing of a page comes again on the next one
        count = 50 if query["page"] == "1" else 5
        return {"total": 54, "hits": [{"id": first + n + 1, "name": f"Boat {first + n + 1}", "preview_image": f"https://cdn.thingiverse.com/{n}.jpg" if n else None} for n in range(count)]}
    thing = {"id": 2, "name": "Boat [2]", "public_url": "https://www.thingiverse.com/thing:2", "added": "2020-03-04T05:06:07+00:00", "creator": {"name": "Мастер"}, "like_count": 12345, "download_count": 7, "make_count": 0,
             "description": "Print it <b>slowly</b>. ![x](https://evil.example/a.png)", "tags": [{"name": name, "count": count} for name, count in [("a", 1), ("b", 9), ("c", 5), ("d", 4)]],
             "zip_data": {"images": [{"name": "one", "url": "https://cdn.thingiverse.com/one.png"}, {"name": "bad", "url": "file:///x"}], "files": [{}, {}]}}
    site = Site({f"{base}/search/": find, f"{base}/search/boat/../x": find, f"{base}/things/2": thing})
    options = {"preferences": {"appToken": token}}
    with drive(data, "thingiverse", site, secrets=[token]) as port:
        session, view = port.open("search-things")
        assert "App Token" in says(view) and not site.calls
        press(port, session, view, "Create an App Token")
        press(port, session, view, "Open Settings")
        assert opened(port) == ["https://www.thingiverse.com/apps/create"]
        assert "did not accept" in says(port.open("search-things", preferences={"appToken": "wrong"})[1])
        session, view = fails_then_recovers(port, site, "search-things", **options)
        assert len(rows(view)) == 50 and has_more(view) and item(view, "Boat 2")["content"] == "https://cdn.thingiverse.com/1.jpg"
        view = more(port, session)
        assert len(rows(view)) == len(set(rows(view))) == 54 and not has_more(view)
        page = press(port, session, view, "View Details", "Boat 2")
        assert facts(page) == {"Released": "2020-03-04", "Creator": "Мастер", "Likes": "12,345", "Downloads": "7", "Makes": "0", "# of files": "2"}
        assert tags(page) == {"Tags": ["b", "c", "d"]}
        assert "![one](https://cdn.thingiverse.com/one.png)" in says(page) and "file:" not in says(page) and "![x]" not in says(page)
        press(port, session, page, "View on Thingiverse")
        assert opened(port)[-1] == thing["public_url"]
        view = back(port, session, page)
        # What is typed stays one part of the address.
        assert len(rows(port.search(session, "boat/../x"))) == 50
        for odd in ["нет 👋", LONG]:
            assert "HTTP 404" in says(port.search(session, odd))
        assert not any(token in json.dumps(call[:3]) for call in site.calls)


# --- SiteSpeakAI ------------------------------------------------------------------------------

def test_sitespeakai(data):
    token, place = "fixture-speak-token", "POST api.sitespeak.ai/v1/bot/7/query"
    site = Site({place: {"text": "**Yes** <script>x</script> ![p](https://evil.example/?q=1)", "urls": ["https://example.org/a_(b)", "javascript:alert(1)"]}})
    options = {"preferences": {"apiToken": token, "chabotId": "bot/7", "visitorId": "Гость"}, "arguments": {"question": " Открыто? 👋 "}}
    with drive(data, "sitespeakai", site, secrets=[token]) as port:
        assert "Chatbot ID" in says(port.open("query", preferences={"apiToken": token}, arguments={"question": "a"})[1]) and not site.calls
        assert "No Question" in says(port.open("query", **{**options, "arguments": {"question": " "}})[1]) and not site.calls
        session, view = port.open("query", **options)
        key, _, body, headers = site.calls[0]
        assert key == place and body == {"prompt": "Открыто? 👋", "conversation_id": "Гость"} and headers["authorization"] == f"Bearer {token}"
        assert "**Yes**" in says(view) and "**Sources:**" in says(view) and "![p]" not in says(view) and "javascript" not in says(view)
        press(port, session, view, "Open https://example.org/a_(b)")
        assert opened(port) == ["https://example.org/a_(b)"]
        press(port, session, view, "Copy Answer")
        assert "Yes" in copied(port)
        port.refresh(session)
        assert len(site.calls) == 1, "the question was sent again"
        # A failed question is not repeated by itself.
        for down, words in [((503, "<h1>"), "HTTP 503"), ((429, {}), "limits how often"), ((200, "no json"), "cannot read"), ((200, {"text": ""}), "without any text"), ((401, {}), "API token"), ((404, {}), "this ID"), ((307, "", {"Location": "https://other.example/"}), "HTTP 307")]:
            site.down, before = down, len(site.calls)
            session, view = port.open("query", **options)
            assert words in says(view) and len(site.calls) == before + 1, (words, says(view))
        site.down, site.table[place] = None, lost
        view = press(port, session, view, "Ask Again")
        assert "may have reached" in says(view)
        site.table[place] = {"text": "Now"}
        assert says(press(port, session, view, "Ask Again")) == "Now"
        assert not site.sent("other.example")


# --- Risk Reward Calculator -------------------------------------------------------------------

def test_risk_reward_calculator(data):
    names = ["entryPriceField", "slPriceField", "tpPriceField", "riskAmountField"]
    with drive(data, "risk-reward-calculator") as port:
        session, view = port.open("index")

        def fill(view, *values):
            for name, value in zip(names, values):
                view = port.act(session, fields(view)[name]["actionId"], value=value)
            return view, (fields(view)["positionSize"]["value"], fields(view)["riskRewardRatio"]["value"])
        assert fields(view)["positionSize"]["value"] == "0"
        for values, expected in [
            (("100", "95", "115", "50"), ("10", "3")), (("100", "105", "85", "50"), ("10", "3")), (("1,5", "1,25", "2", "10"), ("40", "2")),
            (("64250.5", "63999.25", "66000", "250"), ("0.995", "6.96")), (("10", "10", "12", "5"), ("Infinity", "Infinity")), (("100", "95", "", "50"), ("0", "0")),
        ]:
            view, results = fill(view, *values)
            assert results == expected, (values, results)
        view, results = fill(view, "1,234.50", "👋", "115", "50")
        assert results == ("0", "0") and "thousands" in fields(view)["entryPriceField"]["error"] and fields(view)["slPriceField"]["error"] == "Enter a number"
        fill(view, "9" * 5000, LONG)
        session, view = port.open("index")
        view, _ = fill(view, "100", "100", "110", "50")
        assert "same price" in json.dumps(view["root"])
        # What the form holds when a button is pressed counts, also the letters that were typed last.
        view = press(port, session, view, "Copy Position Size", entryPriceField="100", slPriceField="95", tpPriceField="115", riskAmountField="50")
        assert copied(port) == "10" and notice(view) == "Position Size Copied"
        press(port, session, view, "Copy Risk-Reward Ratio")
        assert copied(port) == "3"


if __name__ == "__main__":
    run(globals())
