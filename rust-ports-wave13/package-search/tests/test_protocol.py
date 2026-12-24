"""Protocol tests for the package-search lane. Run through tools/verify.py."""
import base64
import json
import os
from pathlib import Path
import sys
import time
from urllib.parse import parse_qs, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
COPY = {"host.clipboard.write": True}


def copied(port):
    return [params["text"] for method, params in port.calls if method == "host.clipboard.write"]


def dropdown(view):
    return view["root"]["props"]["searchBarAccessory"]["props"]["actionId"]


def options(view):
    return [c["props"]["value"] for c in view["root"]["props"]["searchBarAccessory"]["children"]]


def markdown(view):
    return view["root"]["props"]["markdown"]


def rows(view, kind):
    return {props["title"]: props for props in items(view, kind)}


def svg_in(source):
    prefix = "data:image/svg+xml;base64,"
    assert source.startswith(prefix), source[:80]
    return base64.b64decode(source[len(prefix):]).decode()


def header(headers, name):
    return next((v for k, v in headers.items() if k.lower() == name.lower()), None)


class Site:
    """Routes by host and path; `down` makes chosen hosts fail."""

    def __init__(self, routes):
        self.routes, self.down = routes, {}

    def __call__(self, method, host, path, query, headers, body):
        if host in self.down:
            return self.down[host]
        answer = self.routes.get((host, path))
        if callable(answer):
            answer = answer(query, headers, body)
        return answer if answer is not None else (404, "missing")


# ---------------------------------------------------------------- python

PAGE = {
    "info": {"name": "fastapi", "version": "2.0", "summary": "Web framework", "description": "# FastAPI docs",
             "description_content_type": "text/markdown", "keywords": "web,api", "requires_python": ">=3.9",
             "project_urls": {"Source": "https://github.com/x/fastapi", "Bad": "javascript:1"}},
    "urls": [{"upload_time_iso_8601": "2025-03-23T12:55:42.101023Z"}],
}


def python_site(index):
    return Site({("pypi.org", "/pypi/fastapi/json"): (200, PAGE),
                 ("www.dolthub.com", "/api/v1alpha1/iloveitaly/pypi/main"): index})


def index_rows(*names):
    return 200, {"query_execution_status": "Success",
                 "rows": [{"name": n, "summary": f"About {n}", "version": "1.0"} for n in names]}


def test_python_search_details_and_copy(data):
    site = python_site(lambda *_: index_rows("fastapi-users", "fastapi"))
    with web(site) as (origin, seen):
        with Port(BINS, LANE, "python", data, {**COPY, "host.shell.open": True}, origin) as port:
            session, view = port.open("search-pypi")
            assert view["root"]["children"][0]["type"] == "List.EmptyView" and not seen, seen
            view = port.search(session, "fastapi")
            found = rows(view, "List.Item")
            assert list(found)[:2] == ["fastapi", "fastapi-users"], found
            assert found["fastapi"]["accessories"] == [{"text": "v2.0"}], found
            sql = next(parse_qs(s[3])["q"][0] for s in seen if s[1] == "www.dolthub.com")
            assert "LIKE 'fastapi%'" in sql, sql
            port.act(session, action(view, "Copy Install Command", found["fastapi-users"]))
            port.act(session, action(view, "Search on pypi.org"))
            detail = port.act(session, action(view, "View Details", found["fastapi"]))
            assert markdown(detail) == "# FastAPI docs", detail
            meta = {n["props"].get("title"): n["props"] for n in nodes(detail["root"]["metadata"])}
            assert meta["Requires Python"]["text"] == ">=3.9" and "2025" in meta["Released"]["text"], meta
            assert meta["Source"]["target"].startswith("https://github.com/") and "target" not in meta["Bad"], meta
            port.act(session, action(detail, "Copy Name With Version"))
            assert copied(port) == ["pip install fastapi-users", "fastapi==2.0"], port.calls
            assert port.calls[1] == ("host.shell.open", {"target": "https://pypi.org/search/?q=fastapi"}), port.calls
            view = port.act(session, detail["root"]["props"]["backActionId"])
            assert "fastapi-users" in titles(view), view


def test_python_shows_the_exact_match_while_names_are_slow(data):
    def slow(*_):
        time.sleep(8)
        return index_rows("fastapi", "fastapi-users")

    with web(python_site(slow)) as (origin, _):
        with Port(BINS, LANE, "python", data, {}, origin) as port:
            session, _ = port.open("search-pypi")
            view = port.search(session, "fastapi")
            assert "fastapi" in titles(view) and "fastapi-users" not in titles(view), titles(view)
            assert view["root"]["props"]["isLoading"] is True and view["refreshMs"] == 1000, view
            assert port.refresh(session)["mode"] == "unchanged"
            for _ in range(40):
                view = port.refresh(session)
                if view["mode"] == "view":
                    break
                time.sleep(0.5)
            assert "fastapi-users" in titles(view) and view["refreshMs"] is None, view


def test_python_recovers_after_failure(data):
    answers = [(503, "down"), (200, "nonsense"), (200, {"query_execution_status": "Error"}), index_rows("numpy")]
    with web(python_site(lambda *_: answers.pop(0))) as (origin, _):
        with Port(BINS, LANE, "python", data, {}, origin) as port:
            session, _ = port.open("search-pypi")
            view = port.search(session, "nump")
            for expected in ("HTTP 503", "invalid JSON", "could not finish"):
                assert expected in items(view, "List.Item")[0]["subtitle"], view
                view = port.act(session, action(view, "Refresh"))
            assert "numpy" in titles(view), view


def test_python_missing_page_recovers_and_odd_input_is_safe(data):
    site = python_site(lambda *_: index_rows("fastapi"))
    with web(site) as (origin, seen):
        with Port(BINS, LANE, "python", data, {}, origin) as port:
            session, _ = port.open("search-pypi")
            view = port.search(session, "питон 🐍")
            assert "Latin letters" in items(view, "List.Item")[0]["subtitle"] and not seen, view
            port.search(session, "x' OR '1'='1" + "y" * 5000)
            sql = [unquote(s[3]) for s in seen if s[1] == "www.dolthub.com"][-1]
            assert sql.count("'") == 2, sql
            view = port.search(session, "fastapi")
            site.down["pypi.org"] = (500, "")
            detail = port.act(session, action(view, "View Details"))
            assert "Could not load" in markdown(detail), detail
            site.down.clear()
            detail = port.act(session, action(detail, "Refresh"))
            assert markdown(detail) == "# FastAPI docs", detail


def test_python_interpreter_opens_in_a_terminal(data):
    if os.name != "nt":
        return
    tools = data / "tools"
    tools.mkdir()
    (tools / "python.exe").write_bytes(b"never started")
    env = {"PATH": str(tools)}
    effects = {"host.shell.open": True, "host.shell.openWithApp": True}
    with Port(BINS, LANE, "python", data / "a", effects, env=env) as port:
        _, reply = port.open("python-interpretor")
        assert reply["mode"] == "no-view" and "new window" in reply["message"], reply
        assert port.calls == [("host.shell.open", {"target": str(tools / "python.exe")})], port.calls
    (tools / "wt.exe").write_bytes(b"never started")
    with Port(BINS, LANE, "python", data / "b", effects, env=env) as port:
        _, reply = port.open("python-interpretor")
        assert "Windows Terminal" in reply["message"], reply
        assert port.calls == [("host.shell.openWithApp", {"path": str(tools / "python.exe"),
                                                          "appPath": str(tools / "wt.exe")})], port.calls
    broken = {"host.shell.open": True, "host.shell.openWithApp": RuntimeError("no terminal")}
    with Port(BINS, LANE, "python", data / "c", broken, env=env) as port:
        port.open("python-interpretor")
        assert [c[0] for c in port.calls] == ["host.shell.openWithApp", "host.shell.open"], port.calls


def test_python_interpreter_missing(data):
    if os.name != "nt":
        return
    with Port(BINS, LANE, "python", data, {}, env={"PATH": str(data)}) as port:
        port.open("python-interpretor", error="Python was not found")


# ---------------------------------------------------------------- nixpkgs-search

CHANNEL_FILE = """
  "nixos-26.11" = { job = "x";
     status = "stable";
  };
  "nixos-25.11" = {
     status = "unmaintained";
  };
"""


def nix_package(name, **more):
    return {"_id": name, "_source": {
        "package_attr_name": name, "package_pname": name, "package_pversion": "1.2", "package_description": "Fast *tool*",
        "package_homepage": ["https://example.org/x"], "package_position": f"pkgs/{name}/package.nix:68",
        "package_outputs": ["out", "man"], "package_default_output": "out", "package_system": "x86_64-linux",
        "package_platforms": ["x86_64-linux", "mips-linux"],
        "package_license": [{"fullName": "MIT License", "url": "https://spdx.org/licenses/MIT.html"}], **more}}


class Nix(Site):
    def __init__(self, version="53"):
        self.version, self.total, self.searches = version, 2, []
        super().__init__({
            ("raw.githubusercontent.com", "/NixOS/nixos-search/main/version.nix"):
                lambda *_: (200, f'{{\n  import = "99";\n  frontend = "{self.version}";\n}}'),
            ("raw.githubusercontent.com", "/NixOS/infra/main/channels.nix"): (200, CHANNEL_FILE),
        })

    def __call__(self, method, host, path, query, headers, body):
        if host == "search.nixos.org" and host not in self.down:
            if not path.startswith(f"/backend/latest-{self.version}-nixos-"):
                return 404, {"error": {"type": "index_not_found_exception"}, "status": 404}
            self.searches.append((path, header(headers, "Authorization"), json.loads(body)))
            size = min(self.searches[-1][2]["size"], self.total)
            hits = [nix_package("ripgrep"), nix_package("ripgrep-all", package_homepage=None, package_license=None)]
            hits += [nix_package(f"p{i}") for i in range(max(0, size - 2))]
            return 200, {"hits": {"total": {"value": self.total, "relation": "eq"}, "hits": hits[:size]}}
        return super().__call__(method, host, path, query, headers, body)


def test_nixpkgs_search_shows_packages_and_switches_branch(data):
    nix = Nix()
    with web(nix) as (origin, _):
        with Port(BINS, LANE, "nixpkgs-search", data, {**COPY, "host.shell.open": True}, origin) as port:
            session, view = port.open("index")
            assert options(view) == ["unstable", "26.11"] and not nix.searches, view
            view = port.search(session, "ripgrep")
            path, login, body = nix.searches[-1]
            assert path == "/backend/latest-53-nixos-unstable/_search" and login.startswith("Basic "), path
            assert body["size"] == 20, body
            found = rows(view, "List.Item")
            assert list(found) == ["ripgrep", "ripgrep-all"], found
            detail = next(n for n in nodes(view["root"]) if n["type"] == "List.Item.Detail")
            assert detail["props"]["markdown"] == "# ripgrep\n\nFast \\*tool\\*", detail
            texts = [n["props"].get("text") for n in nodes(detail)]
            assert "MIT License" in texts and "x86_64-linux" in texts and "mips-linux" not in texts, texts
            port.act(session, action(view, "Copy Attribute Name", found["ripgrep-all"]))
            port.act(session, action(view, "Copy Source URL", found["ripgrep"]))
            assert copied(port) == ["ripgrep-all",
                                    "https://github.com/NixOS/nixpkgs/blob/nixos-unstable/pkgs/ripgrep/package.nix"]
            view = port.act(session, dropdown(view), value="26.11")
            assert nix.searches[-1][0] == "/backend/latest-53-nixos-26.11/_search", nix.searches[-1]
            port.act(session, action(view, "Open Package Details", items(view)[0]))
            assert port.calls[-1][1]["target"].startswith("https://search.nixos.org/packages?channel=26.11&show=ripgrep")
        with Port(BINS, LANE, "nixpkgs-search", data, {}, origin) as port:
            _, view = port.open("index")
            assert view["root"]["props"]["searchBarAccessory"]["props"]["value"] == "26.11", view


def test_nixpkgs_search_follows_a_new_index_version(data):
    nix = Nix("53")
    with web(nix) as (origin, seen):
        with Port(BINS, LANE, "nixpkgs-search", data, {}, origin) as port:
            session, _ = port.open("index")
            nix.version = "54"
            view = port.search(session, "ripgrep")
            assert titles(view) == ["ripgrep", "ripgrep-all"], view
            assert nix.searches[-1][0].startswith("/backend/latest-54-"), nix.searches
            before = len(seen)
            port.search(session, "ripgrep-all")
            assert len(seen) == before + 1, seen[before:]


def test_nixpkgs_search_loads_more_and_respects_size(data):
    nix = Nix()
    nix.total = 35
    with web(nix) as (origin, _):
        with Port(BINS, LANE, "nixpkgs-search", data, {}, origin) as port:
            session, _ = port.open("index", preferences={"searchSize": "10"})
            view = port.search(session, "p")
            assert len(titles(view)) == 10 and view["root"]["props"]["__hasMore"], view
            for _ in range(3):
                view = port.request("session.call", sessionId=session, operation="extension:load-more", payload={})
            assert len(titles(view)) == 35 and not view["root"]["props"]["__hasMore"], len(titles(view))


def test_nixpkgs_search_recovers_after_failure(data):
    nix = Nix()
    nix.down["raw.githubusercontent.com"] = (429, "")
    with web(nix) as (origin, _):
        with Port(BINS, LANE, "nixpkgs-search", data, {}, origin) as port:
            session, view = port.open("index")
            assert "rate limiting" in items(view, "List.EmptyView")[0]["description"], view
            nix.down.clear()
            view = port.act(session, action(view, "Refresh"))
            assert "Type a package" in items(view, "List.EmptyView")[0]["description"], view
            for answer, expected in [((500, ""), "HTTP 500"), ((401, ""), "public login"), ((200, "x"), "invalid JSON"),
                                     ((200, {}), "unexpected answer"), ((404, ""), "does not index")]:
                nix.down["search.nixos.org"] = answer
                view = port.search(session, "ripgrep")
                assert expected in items(view, "List.EmptyView")[0]["description"], (expected, view)
            nix.down.clear()
            view = port.act(session, action(view, "Refresh"))
            assert "ripgrep" in titles(view), view


# ---------------------------------------------------------------- simple-icons

BRANDS = [
    {"title": ".NET", "slug": "dotnet", "hex": "512BD4", "source": "https://dot.net", "license": {"type": "CC0-1.0"}},
    {"title": "GitHub", "slug": "github", "hex": "181717", "aliases": {"aka": ["Octocat"]}},
    {"title": "Snapchat", "slug": "snapchat", "hex": "FFFC00"},
]


def brand_site(icons=BRANDS, version="16.0.0"):
    drawing = '<svg role="img" viewBox="0 0 24 24" xmlns="http://www.w3.org/2000/svg"><title>x</title><path d="M1 2h3"/></svg>'
    cdn = {("cdn.jsdelivr.net", f"/npm/simple-icons@{version}/icons/{i['slug']}.svg"): (200, drawing) for i in icons}
    return Site({
        ("data.jsdelivr.com", "/v1/packages/npm/simple-icons/resolved"): lambda *_: (200, {"version": version}),
        ("cdn.jsdelivr.net", f"/npm/simple-icons@{version}/data/simple-icons.json"): (200, icons),
        **cdn,
    })


def test_simple_icons_grid_search_and_detail(data):
    with web(brand_site()) as (origin, seen):
        with Port(BINS, LANE, "simple-icons", data, {**COPY, "host.shell.open": True}, origin) as port:
            session, view = port.open("index")
            tiles = rows(view, "Grid.Item")
            assert list(tiles) == [".NET", "GitHub", "Snapchat"], tiles
            assert 'fill="#512BD4"' in svg_in(tiles[".NET"]["content"]["value"]["source"]), tiles
            assert set(tiles["GitHub"]["content"]["value"]["source"]) == {"light", "dark"}, tiles
            view = port.act(session, dropdown(view), value="large")
            assert view["root"]["props"]["columns"] == 3, view
            view = port.search(session, "octo")
            assert titles(view, "Grid.Item") == ["GitHub"], view
            port.act(session, action(view, "Copy SVG"))
            detail = port.act(session, action(view, "See Details"))
            assert markdown(detail).startswith("# GitHub\n\n![Icon](data:image/svg+xml;base64,"), detail
            assert detail["actions"][0]["title"].startswith("Open With"), detail["actions"][0]
            texts = [n["props"].get("text") for n in nodes(detail["root"]["metadata"])]
            assert "Octocat" in texts and "#181717" in texts, texts
            for title in ["Copy SVG Path", "Copy Color", "Copy CDN Link", "Copy jsDelivr Link", "Copy unpkg Link",
                          "Copy HTML Code", "Copy UTF Code", "Copy Font Character"]:
                port.act(session, action(detail, title))
            first, *rest = copied(port)
            assert first.startswith('<svg fill="#181717" role="img"'), first
            assert rest == ["M1 2h3", "181717", "https://cdn.simpleicons.org/github",
                            "https://cdn.jsdelivr.net/npm/simple-icons@16.0.0/icons/github.svg",
                            "https://unpkg.com/simple-icons@16.0.0/icons/github.svg",
                            f"&#{0xEA02};", "\\u{EA02}", chr(0xEA02)], rest
            badge = port.act(session, action(detail, "Make Badge"))
            port.act(session, action(badge, "Copy Markdown"))
            assert copied(port)[-1] == ("![GitHub](https://img.shields.io/badge/GitHub-181717?logo=github"
                                        "&logoColor=white)"), copied(port)
            detail = port.act(session, badge["root"]["props"]["backActionId"])
            view = port.act(session, detail["root"]["props"]["backActionId"])
            assert titles(view, "Grid.Item") == ["GitHub"] and view["root"]["props"]["columns"] == 3, view
        # A new start uses the saved catalog, drawings and icon size.
        before = len(seen)
        with Port(BINS, LANE, "simple-icons", data, {}, origin) as port:
            _, view = port.open("index")
            assert len(titles(view, "Grid.Item")) == 3 and len(seen) == before, seen[before:]
            assert view["root"]["props"]["columns"] == 3, view


def test_simple_icons_settings_change_actions(data):
    with web(brand_site()) as (origin, _):
        effects = {"host.clipboard.pasteText": True}
        chosen = {"usePasteInsteadOfCopy": True, "defaultDetailAction": "CopySlug", "defaultLoadSvgAction": "PureSvg",
                  "displaySimpleIconsFontFeatures": False}
        with Port(BINS, LANE, "simple-icons", data, effects, origin) as port:
            session, view = port.open("index", preferences=chosen)
            port.act(session, action(view, "Paste SVG", items(view, "Grid.Item")[0]))
            assert port.calls[0][1]["text"].startswith('<svg role="img"'), port.calls
            detail = port.act(session, action(view, "See Details"))
            shown = [a["title"] for a in detail["actions"]]
            assert shown[0] == "Paste Slug" and "Paste HTML Code" not in shown, shown


def test_simple_icons_open_with_a_program(data):
    programs = [{"name": "Zed", "path": "C:\\zed.exe"}, {"name": "Affinity", "path": "C:\\affinity.exe"}, {"name": ""}]
    effects = {"host.apps.list": programs, "host.shell.openWithApp": True, "host.shell.open": True,
               "host.shell.reveal": True}
    with web(brand_site()) as (origin, _):
        with Port(BINS, LANE, "simple-icons", data, effects, origin) as port:
            session, view = port.open("index")
            detail = port.act(session, action(view, "See Details"))
            view = port.act(session, action(detail, "Open With\u2026"))
            assert titles(view) == ["Default program", "Show in folder", "Affinity", "Zed"], titles(view)
            port.act(session, action(view, "Open With This Program", items(view)[3]))
            method, params = port.calls[-1]
            assert method == "host.shell.openWithApp" and params["appPath"] == "C:\\zed.exe", port.calls
            saved = Path(params["path"])
            assert saved.name == "dotnet.svg" and 'fill="#512BD4"' in saved.read_text(encoding="utf-8"), saved
            assert data in saved.parents, saved


def test_simple_icons_ai_search_keeps_only_real_brands(data):
    asked = []

    def answer(params):
        asked.append(params["prompt"])
        return RuntimeError("No AI model is set up") if len(asked) == 1 else "snapchat, madeupbrand\ndotnet"

    with web(brand_site()) as (origin, _):
        with Port(BINS, LANE, "simple-icons", data, {"host.ai.ask": answer}, origin) as port:
            session, _ = port.open("index")
            view = port.search(session, "ghost logo")
            assert titles(view, "Grid.Item") == [] and view["actions"], view
            failed = port.act(session, action(view, "Search With AI"))
            assert "No AI model" in failed["effects"][0]["title"], failed
            view = port.act(session, action(view, "Search With AI"))
            assert titles(view, "Grid.Item") == ["Snapchat", ".NET"] and "ghost logo" in asked[1], view
            assert titles(port.search(session, "github"), "Grid.Item") == ["GitHub"]
            other, _ = port.open("index", preferences={"enableAiSearch": False})
            view = port.search(other, "ghost logo")
            assert "Search With AI" not in [a["title"] for a in view["actions"]], view


def test_simple_icons_release_notes(data):
    site = brand_site()
    notes = ("api.github.com", "/repos/simple-icons/simple-icons/releases")
    tokens = []

    def respond(query, headers, body):
        tokens.append(header(headers, "Authorization"))
        return answers.pop(0)

    release = {"name": "Release 16.0.0", "created_at": "2020-01-01T00:00:00Z", "body": "## New\n- Turbo (#1) (@me)\n"}
    answers = [(403, "{}"), (401, "{}"), (200, [release])]
    site.routes[notes] = respond
    with web(site) as (origin, _):
        with Port(BINS, LANE, "simple-icons", data, {"host.settings.open": True}, origin) as port:
            session, view = port.open("index", preferences={"githubToken": "secret-token"})
            view = port.act(session, action(view, "View Release Notes"))
            assert "request limit" in markdown(view), view
            port.act(session, action(view, "Open Settings"))
            view = port.act(session, action(view, "Refresh"))
            assert "rejected the token" in markdown(view), view
            view = port.act(session, action(view, "Refresh"))
            text = markdown(view)
            assert "### New\n- Turbo\n" in text and "years ago" in text, text
            assert tokens == ["Bearer secret-token"] * 3 and "secret-token" not in json.dumps(view), tokens


def test_simple_icons_recovers_and_keeps_its_saved_catalog(data):
    site = brand_site()
    site.down["data.jsdelivr.com"] = (500, "")
    with web(site) as (origin, _):
        with Port(BINS, LANE, "simple-icons", data, {}, origin) as port:
            session, view = port.open("index")
            assert "HTTP 500" in markdown(view), view
            site.down = {"cdn.jsdelivr.net": (200, "not json")}
            view = port.act(session, action(view, "Refresh"))
            assert "invalid JSON" in markdown(view), view
            site.down.clear()
            view = port.act(session, action(view, "Refresh"))
            assert len(titles(view, "Grid.Item")) == 3, view
            site.down["data.jsdelivr.com"] = (500, "")
            view = port.act(session, action(view, "Refresh Catalog"))
            assert len(titles(view, "Grid.Item")) == 3 and "HTTP 500" in view["effects"][0]["title"], view
            _, view = port.open("index", preferences={"releaseVersion": "git:nope"})
            assert "simple" in markdown(view) and "Release Version" in markdown(view), view


def test_simple_icons_updates_and_repairs_the_saved_catalog(data):
    store = data / "catalog" / "storage.json"
    with web(brand_site()) as (origin, _):
        with Port(BINS, LANE, "simple-icons", data, {}, origin) as port:
            port.open("index")
    saved = json.loads(store.read_text(encoding="utf-8"))
    saved["checkedAt"] -= 2 * 24 * 3600
    store.write_text(json.dumps(saved), encoding="utf-8")
    with web(brand_site(BRANDS[:1], "17.0.0")) as (origin, _):
        with Port(BINS, LANE, "simple-icons", data, {}, origin) as port:
            _, view = port.open("index")
            assert titles(view, "Grid.Item") == [".NET"] and "17.0.0" in view["title"], view
        assert [p.name for p in (data / "icon-files").iterdir()] == ["simple-icons@17.0.0"]
        store.write_text("{broken", encoding="utf-8")
        with Port(BINS, LANE, "simple-icons", data, {}, origin) as port:
            _, view = port.open("index")
            assert titles(view, "Grid.Item") == [".NET"], view
        assert json.loads(store.read_text(encoding="utf-8"))["value"]["version"] == "17.0.0"


def test_simple_icons_pages_a_large_catalog(data):
    many = [{"title": f"Brand {i:04}", "slug": f"brand{i:04}", "hex": "123456"} for i in range(700)]
    site = brand_site(many)
    with web(site) as (origin, seen):
        with Port(BINS, LANE, "simple-icons", data, {}, origin) as port:
            session, view = port.open("index")
            assert len(titles(view, "Grid.Item")) == 96 and view["root"]["props"]["__hasMore"], view["root"]["props"]
            # Drawings that take too long are left to the app, so a busy computer may ask for fewer.
            assert 0 < sum("/icons/" in s[2] for s in seen) <= 96, len(seen)
            for _ in range(4):
                view = port.request("session.call", sessionId=session, operation="extension:load-more", payload={})
            assert len(titles(view, "Grid.Item")) == 480 and not view["root"]["props"]["__hasMore"]
            view = port.act(session, action(view, "Next Page"))
            assert titles(view, "Grid.Item")[0] == "Brand 0480", titles(view, "Grid.Item")[0]
            view = port.act(session, action(view, "Previous Page"))
            assert titles(view, "Grid.Item")[0] == "Brand 0000"
            _, view = port.open("index", preferences={"shuffleOnStart": True})
            assert titles(view, "Grid.Item") != [f"Brand {i:04}" for i in range(96)]


# ---------------------------------------------------------------- phosphor-icons

MODULE = """
var t = ((i) => (i.BOLD = "bold", i))(t || {}), e = /* @__PURE__ */ ((i) => (i.NATURE = "nature", i.MAP = "maps & travel", i))(e || {});
const n = [
  { name: "acorn", pascal_name: "Acorn", categories: [e.NATURE], tags: ["*new*", "nut"], codepoint: 1 },
  { name: "house", pascal_name: "House", categories: [e.MAP], tags: ["home"], codepoint: 2 }
];
"""


def phosphor_site():
    drawing = '<svg viewBox="0 0 256 256" fill="currentColor"><path d="M0 0"/></svg>'
    files = {}
    for name in ("acorn", "house"):
        for weight in ("regular", "bold"):
            file = name if weight == "regular" else f"{name}-{weight}"
            files["cdn.jsdelivr.net", f"/npm/@phosphor-icons/core@2.1.1/assets/{weight}/{file}.svg"] = (200, drawing)
    return Site({
        ("data.jsdelivr.com", "/v1/packages/npm/@phosphor-icons/core/resolved"): (200, {"version": "2.1.1"}),
        ("cdn.jsdelivr.net", "/npm/@phosphor-icons/core@2.1.1/dist/index.mjs"): (200, MODULE),
        ("raw.githubusercontent.com", "/phosphor-icons/core/main/raw/bold/house-bold.svg"):
            (200, '<svg stroke="currentColor"></svg>'),
        **files,
    })


def test_phosphor_icons_search_weight_and_copy(data):
    with web(phosphor_site()) as (origin, _):
        with Port(BINS, LANE, "phosphor-icons", data, COPY, origin) as port:
            session, view = port.open("search")
            assert view["root"]["type"] == "Grid" and titles(view, "Grid.Item") == ["acorn", "house"], view
            source = items(view, "Grid.Item")[0]["content"]["value"]["source"]
            assert "currentColor" not in svg_in(source["dark"]) and source["dark"] != source["light"], source
            port.act(session, action(view, "Copy React"))
            view = port.act(session, dropdown(view), value="bold")
            view = port.search(session, "TRAVEL")
            assert titles(view, "Grid.Item") == ["house"], view
            for title in ["Copy Name", "Copy SVG", "Copy SVG With Strokes", "Copy HTML", "Copy React", "Copy Vue"]:
                port.act(session, action(view, title))
            assert copied(port) == [
                "<Acorn size={32} />", "house", '<svg viewBox="0 0 256 256" fill="currentColor"><path d="M0 0"/></svg>',
                '<svg stroke="currentColor"></svg>', '<i class="ph-bold ph-house"></i>',
                '<House weight="bold" size={32} />', '<ph-house weight="bold" :size="32" />'], copied(port)
            view = port.search(session, "ничего 🙈")
            assert items(view, "Grid.EmptyView")[0]["title"] == "No icons found", view
        with Port(BINS, LANE, "phosphor-icons", data, {}, origin) as port:
            _, view = port.open("search", preferences={"view": "list"})
            assert view["root"]["type"] == "List" and titles(view) == ["acorn", "house"], view
            assert "source" in items(view)[0]["icon"], view
            assert view["root"]["props"]["searchBarAccessory"]["props"]["value"] == "bold", view


def test_phosphor_icons_recovers_after_failure(data):
    site = phosphor_site()
    site.down["cdn.jsdelivr.net"] = (200, "<html>changed</html>")
    with web(site) as (origin, _):
        with Port(BINS, LANE, "phosphor-icons", data, COPY, origin) as port:
            session, view = port.open("search")
            assert "could not be read" in markdown(view), view
            site.down = {"data.jsdelivr.com": (429, "")}
            view = port.act(session, action(view, "Refresh"))
            assert "rate limiting" in markdown(view), view
            site.down.clear()
            view = port.act(session, action(view, "Refresh"))
            assert len(titles(view, "Grid.Item")) == 2, view
            # A drawing that cannot be loaded falls back to its address and says so when copied.
            site.down["cdn.jsdelivr.net"] = (503, "")
            view = port.act(session, dropdown(view), value="thin")
            assert items(view, "Grid.Item")[0]["content"]["value"]["source"].startswith("https://cdn.jsdelivr.net/")
            port.act(session, action(view, "Copy SVG"), error="HTTP 503")
            assert copied(port) == [], port.calls


# ---------------------------------------------------------------- openrouter-model-search

def model(ident, name, created, **more):
    return {"id": ident, "name": name, "created": created, "description": "Good at [code](https://example.org).",
            "context_length": 1050000, "pricing": {"prompt": "0.00004", "completion": "0.0002"},
            "architecture": {"input_modalities": ["text"], "output_modalities": ["text"], "tokenizer": "GPT"},
            "top_provider": {"max_completion_tokens": 128000, "is_moderated": True}, **more}


CATALOG = [
    model("openai/gpt-1", "OpenAI: GPT-1", 100),
    model("meta-llama/llama-9", "Meta: Llama 9", 300, hugging_face_id="meta-llama/Llama-9"),
    model("openai/gpt-2:free", "OpenAI: GPT-2", 200, pricing={}, architecture={}, top_provider={}),
]


def router_site(catalog=CATALOG):
    names = [{"name": f"/{theme}/{logo}.png"} for theme in ("light", "dark") for logo in ("openai", "meta-color")]
    return Site({
        ("openrouter.ai", "/api/v1/models"): (200, {"data": catalog}),
        ("data.jsdelivr.com", "/v1/packages/npm/@lobehub/icons-static-png/resolved"): (200, {"version": "2.0.0"}),
        ("data.jsdelivr.com", "/v1/packages/npm/@lobehub/icons-static-png@2.0.0"): (200, {"files": names}),
    })


def test_openrouter_lists_filters_and_copies(data):
    with web(router_site()) as (origin, seen):
        with Port(BINS, LANE, "openrouter-model-search", data, {**COPY, "host.shell.open": True}, origin) as port:
            session, view = port.open("search-openrouter")
            assert titles(view) == ["Meta: Llama 9", "OpenAI: GPT-2", "OpenAI: GPT-1"], titles(view)
            assert items(view)[0]["icon"]["source"]["dark"].endswith("@2.0.0/dark/meta-color.png"), items(view)[0]
            texts = [n["props"].get("text") for n in nodes(view["root"])]
            for expected in ("In $40.00", "Out $200.00", "In 1,050,000", "Out 128,000", "January 1, 1970"):
                assert expected in texts, (expected, texts)
            assert options(view) == ["__all__", "meta-llama", "openai"], options(view)
            port.act(session, action(view, "Open in Hugging Face"))
            view = port.act(session, dropdown(view), value="openai")
            assert titles(view) == ["OpenAI: GPT-2", "OpenAI: GPT-1"], titles(view)
            view = port.search(session, "gpt-2")
            port.act(session, action(view, "Copy Model ID"))
            port.act(session, action(view, "Open in Chatroom"))
            assert copied(port) == ["openai/gpt-2:free"], port.calls
            opened = [p["target"] for m, p in port.calls if m == "host.shell.open"]
            assert opened == ["https://huggingface.co/meta-llama/Llama-9",
                              "https://openrouter.ai/chat?models=openai%2Fgpt-2%3Afree"], opened
            assert sum(s[1] == "openrouter.ai" for s in seen) == 1, seen
            port.act(session, action(view, "Refresh Model Data"))
            assert sum(s[1] == "openrouter.ai" for s in seen) == 2, seen


def test_openrouter_recovers_and_keeps_saved_models(data):
    site = router_site()
    # Without the logo list the models still appear.
    site.down = {"openrouter.ai": (502, ""), "data.jsdelivr.com": (500, "")}
    with web(site) as (origin, _):
        with Port(BINS, LANE, "openrouter-model-search", data, {}, origin) as port:
            session, view = port.open("search-openrouter")
            assert "HTTP 502" in markdown(view), view
            site.down["openrouter.ai"] = (200, {"data": "changed"})
            view = port.act(session, action(view, "Refresh"))
            assert "could not be read" in markdown(view), view
            del site.down["openrouter.ai"]
            view = port.act(session, action(view, "Refresh"))
            assert len(titles(view)) == 3 and items(view)[0]["icon"] == "raycast-Stars", view
            site.down["openrouter.ai"] = (503, "")
            view = port.act(session, action(view, "Refresh Model Data"))
            assert len(titles(view)) == 3 and "HTTP 503" in view["effects"][0]["title"], view
            view = port.search(session, "модель 🤖")
            assert items(view, "List.EmptyView")[0]["title"] == "No models found", view


def test_openrouter_fits_a_large_catalog(data):
    many = [model(f"openai/m{i}", f"OpenAI: M{i} " + "х" * 60, i, supported_parameters=[f"parameter_{n}" for n in range(25)],
                  hugging_face_id=f"openai/m{i}") for i in range(650)]
    with web(router_site(many)) as (origin, _):
        with Port(BINS, LANE, "openrouter-model-search", data, {}, origin) as port:
            session, view = port.open("search-openrouter")
            assert len(titles(view)) == 100 and view["root"]["props"]["__hasMore"], len(titles(view))
            for _ in range(5):
                view = port.request("session.call", sessionId=session, operation="extension:load-more", payload={})
            assert len(titles(view)) == 600 and not view["root"]["props"]["__hasMore"], len(titles(view))


if __name__ == "__main__":
    run(globals())
