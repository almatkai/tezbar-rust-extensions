"""Protocol tests for the packages-b lane. Run through tools/verify.py."""
import json
from pathlib import Path
import sys
import time
import types
from urllib.parse import parse_qs

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
EFFECTS = {"host.clipboard.write": True, "host.shell.open": True}
CYRILLIC = "\u043f\u0440\u0438\u0432\u0435\u0442 \U0001f389"


def copied(port):
    return [params["text"] for method, params in port.calls if method == "host.clipboard.write"]


def opened(port):
    return [params["target"] for method, params in port.calls if method == "host.shell.open"]


def rows(view):
    return {props["title"]: props for props in items(view)}


def notes(row):
    return [note["text"] for note in row.get("accessories") or []]


def markdown(view):
    return view["root"]["props"]["markdown"]


def facts(root):
    """Label and link rows of a metadata block, by title."""
    return {n["props"]["title"]: n["props"] for n in nodes(root) if n["props"].get("title") and "Metadata" in n["type"]}


def problem(view):
    """The description of the only thing on an empty screen."""
    found = [n["props"] for n in nodes(view["root"]) if n["type"] == "List.EmptyView"]
    assert len(found) == 1 and not items(view), view
    return f"{found[0]['title']}: {found[0]['description']}"


def notice(reply):
    return " ".join(effect["title"] for effect in reply.get("effects") or [])


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def more(port, session, **options):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={}, **options)


def asked(query):
    return {key: values[0] for key, values in parse_qs(query, keep_blank_values=True).items()}


class Site:
    """Routes by host and path; `down` makes chosen hosts fail."""

    def __init__(self, routes):
        self.routes, self.down = routes, {}

    def __call__(self, method, host, path, query, headers, body):
        if host in self.down:
            return self.down[host]
        answer = self.routes.get((host, path))
        if callable(answer):
            answer = answer(asked(query))
        return answer if answer is not None else (404, "missing")


def port(slug, data, origin=None, effects=EFFECTS):
    return Port(BINS, LANE, slug, data, effects, origin)


def check_failures(running, site, session, host, word, expected, garbage="<html>busy</html>"):
    """Every kind of failure gives a readable screen, and Refresh brings the results back."""
    for answer in [(500, "broken"), (429, "slow down"), (404, "gone"), (401, "no"), (200, garbage)]:
        site.down[host] = answer
        view = running.search(session, word)
        said = problem(view)
        assert said.startswith("Could not load the results: ") and len(said) > 45, said
        assert "broken" not in said and "<html" not in said, said
        site.down.clear()
        view = running.act(session, action(view, "Refresh"))
        assert expected in titles(view), (answer, view)
    return view


# ---------------------------------------------------------------- awesome-mac

README = f"""# Awesome Mac
[![badge](https://example.org/b.svg)](https://example.org/badge)
* [Reading](#reading)

## Reading and Writing Tools
### Text Editors
* [Atom Editor](https://atom.example.org) - Hackable editor. [![Open-Source Software][OSS Icon]](https://github.com/x/atom) ![Freeware][Freeware Icon]
* [Zed](https://zed.example.org) - Fast editor written in Rust. ![][OSS] ![][FREE]
* [Bad](javascript:alert) - Not a page.

## Utilities
* [Notes {CYRILLIC}](https://apps.apple.com/app/id1) - Keeps text, unlike an editor.
"""


def test_awesome_mac(data):
    site = Site({("raw.githubusercontent.com", "/jaywcjlove/awesome-mac/master/README.md"): (200, README)})
    site.down["raw.githubusercontent.com"] = (503, "down")
    with web(site) as (origin, seen):
        with port("awesome-mac", data, origin) as running:
            session, view = running.open("searchAwesomeMac")
            assert problem(view).startswith("Could not load the results: "), view
            site.down.clear()
            view = running.act(session, action(view, "Refresh"))
            assert titles(view) == ["Atom Editor", "Zed", f"Notes {CYRILLIC}"], titles(view)
            assert notes(rows(view)["Zed"]) == ["Open Source", "Free", "Text Editors"], rows(view)["Zed"]
            assert rows(view)[f"Notes {CYRILLIC}"]["accessories"][0] == {"text": "App Store"}
            loads = len(seen)
            view = running.search(session, "EDITOR rust")
            assert titles(view) == ["Zed"], view
            running.act(session, action(view, "Open in Browser", rows(view)["Zed"]))
            running.act(session, action(view, "Copy App Name", rows(view)["Zed"]))
            assert opened(running) == ["https://zed.example.org/"] and copied(running) == ["Zed"], running.calls
            assert problem(running.search(session, CYRILLIC * 100)).startswith("Nothing found")
            assert titles(running.search(session, "\u041f\u0420\u0418\u0412\u0415\u0422")) == [f"Notes {CYRILLIC}"]
            assert len(seen) == loads, "Typing must not download the list again"
        # The saved list opens without a network, and a failed update keeps it.
        site.down["raw.githubusercontent.com"] = (500, "down")
        with port("awesome-mac", data, origin) as running:
            session, view = running.open("searchAwesomeMac")
            assert len(titles(view)) == 3 and len(seen) == loads, view
            view = running.act(session, action(view, "Refresh"))
            assert len(titles(view)) == 3 and "Showing the saved list" in notice(view), view


def test_awesome_mac_pages_a_long_list(data):
    lines = "\n".join(f"* [App {n}](https://example.org/{n}) - Tool" for n in range(450))
    site = Site({("raw.githubusercontent.com", "/jaywcjlove/awesome-mac/master/README.md"): (200, "## All\n" + lines)})
    with web(site) as (origin, _):
        with port("awesome-mac", data, origin) as running:
            session, view = running.open("searchAwesomeMac")
            assert len(items(view)) == 100 and view["root"]["props"]["__hasMore"] is True
            assert len(items(more(running, session))) == 200
            view = more(running, session)
            assert len(items(view)) == 300 and view["root"]["props"]["__hasMore"] is False


# ---------------------------------------------------------------- bundlephobia-search

def npm_package(name, **links):
    return {"package": {"name": name, "version": "19.0.0", "description": f"About {name}", "links": links}}


def test_bundlephobia(data):
    found = [npm_package("react", npm="https://www.npmjs.com/package/react", homepage="https://react.dev",
                         repository="git+https://github.com/facebook/react.git"), npm_package("@scope/react")]
    sizes = {"react": (200, {"size": 7360, "gzip": 2880, "version": "19.1.0", "dependencyCount": 0, "hasJSModule": False,
                             "hasSideEffects": True}),
             "@scope/react": (404, {"error": {"code": "PackageNotFoundError", "message": "The package was not <b>found</b>."}})}
    site = Site({("registry.npmjs.org", "/-/v1/search"): lambda q: (200, {"objects": found if q["text"] != "nothing" else []}),
                 ("bundlephobia.com", "/api/size"): lambda q: sizes[q["package"]]})
    with web(site) as (origin, seen):
        with port("bundlephobia-search", data, origin) as running:
            session, view = running.open("index")
            assert "two letters" in problem(view)
            assert "two letters" in problem(running.search(session, "r")) and not seen, seen
            assert problem(running.search(session, "nothing")).startswith("Nothing found")
            view = check_failures(running, site, session, "registry.npmjs.org", "react", "react")
            running.act(session, action(view, "Copy URL", rows(view)["@scope/react"]))
            assert copied(running) == ["https://bundlephobia.com/package/@scope/react"], running.calls
            detail = running.act(session, action(view, "Show Details", rows(view)["react"]))
            text = markdown(detail).replace("\\", "")
            assert "react@19.1.0" in text and "7.19 kB minified" in text and "2.81 kB minified and gzipped" in text, text
            meta = facts(detail["root"]["metadata"])
            assert (meta["Tree shakeable"]["text"], meta["Side effects"]["text"], meta["Dependencies"]["text"]) == ("No", "Yes", "0")
            running.act(session, action(detail, "Open Repository"))
            assert opened(running) == ["https://github.com/facebook/react"], running.calls
            view = back(running, session, detail)
            assert titles(view) == ["react", "@scope/react"], view
            # The service explains a package it cannot measure; an outage is told apart and passes.
            detail = running.act(session, action(view, "Show Details", rows(view)["@scope/react"]))
            assert "The package was not found" in markdown(detail).replace("\\", ""), markdown(detail)
            view = back(running, session, detail)
            detail = running.act(session, action(view, "Show Details", rows(view)["react"]))
            site.down["bundlephobia.com"] = (500, {"error": {"code": "BuildError", "message": "long stack trace"}})
            detail = running.act(session, action(detail, "Refresh"))
            assert "could not build this package" in markdown(detail) and "stack" not in markdown(detail), markdown(detail)
            site.down["bundlephobia.com"] = (200, "not json")
            detail = running.act(session, action(detail, "Refresh"))
            assert "Size not available" in markdown(detail), markdown(detail)
            site.down.clear()
            assert "minified and gzipped" in markdown(running.act(session, action(detail, "Refresh")))


# ---------------------------------------------------------------- cratecast

def crate(name, **links):
    return {"name": name, "max_version": "2.0.0-rc.1", "max_stable_version": "1.0.5", "downloads": 1234567,
            "description": f"About {name}", "documentation": None, "homepage": None, "repository": None, **links}


SYMBOLS = """<html><body><h3>Not here</h3><section id="main-content" class="content"><h1>List of all items</h1>
<h3 id="structs">Structs</h3><ul class="all-items"><li><a href="struct.Md5Core.html">Md5Core</a></li>
<li><a href="block_api/struct.Core.html">block_api::Core</a></li><li><a href="https://evil.example/x.html">evil</a></li></ul>
<h3 id="traits">Traits</h3><ul class="all-items"><li><a href="trait.Digest.html">Digest</a></li></ul></section>
<a href="struct.Outside.html">Outside</a></body></html>"""


def cratecast_site():
    def search(q):
        page = int(q["page"])
        names = {1: ["md-5", "bare"], 2: ["bare", "third"]}[page]
        links = {"homepage": "https://home.example", "documentation": "https://docs.rs/md-5", "repository": "javascript:1"}
        found = [crate(n, **(links if n == "md-5" else {})) for n in names]
        return 200, {"crates": [] if q["q"] == "nothing" else found, "meta": {"total": 150}}

    return Site({("crates.io", "/api/v1/crates"): search,
                 ("docs.rs", "/md-5/1.0.5/"): (302, "", {"Location": "/md-5/1.0.5/md5/"}),
                 ("docs.rs", "/md-5/1.0.5/md5/all.html"): (200, SYMBOLS)})


def test_cratecast_search(data):
    site = cratecast_site()
    with web(site) as (origin, seen):
        with port("cratecast", data, origin) as running:
            session, view = running.open("index")
            assert "crate name" in problem(view) and not seen
            assert problem(running.search(session, "nothing")).startswith("Nothing found")
            view = check_failures(running, site, session, "crates.io", "md5", "md-5")
            first = rows(view)["md-5"]
            assert notes(first) == ["v1.0.5", "1.2m downloads"], first
            running.act(session, first["actionIds"][0])
            assert copied(running) == ['md-5 = "1.0.5"'], running.calls
            offered = [a["title"] for a in view["actions"] if a["id"] in first["actionIds"]]
            assert offered == ["Copy Dependency Line", "View on crates.io", "Open Crate Documentation", "Open Homepage",
                               "View Symbols"], offered
            view = more(running, session)
            assert titles(view) == ["md-5", "bare", "third"] and view["root"]["props"]["__hasMore"] is False, view
            # The setting chooses what Enter does; a crate without that page keeps the usual order.
            session, _ = running.open("index", preferences={"defaultOpenAction": "openHomepage"})
            view = running.search(session, "md5")
            running.act(session, rows(view)["md-5"]["actionIds"][0])
            assert opened(running) == ["https://home.example/"], running.calls
            running.act(session, rows(view)["bare"]["actionIds"][0])
            assert copied(running)[-1] == 'bare = "1.0.5"', running.calls


def test_cratecast_symbols(data):
    site = cratecast_site()
    with web(site) as (origin, seen):
        with port("cratecast", data, origin) as running:
            session, _ = running.open("index")
            view = running.search(session, "md5")
            site.down["docs.rs"] = (503, "down")
            listed = running.act(session, action(view, "View Symbols", rows(view)["md-5"]))
            assert problem(listed).startswith("Could not load the symbols"), listed
            site.down.clear()
            listed = running.act(session, action(listed, "Refresh"))
            assert titles(listed) == ["Md5Core", "Core", "Digest"], listed
            assert titles(listed, "List.Section") == ["Structs", "Traits"]
            assert rows(listed)["Core"]["subtitle"] == "block_api::Core" and notes(rows(listed)["Digest"]) == ["Trait"]
            loads = len(seen)
            picker = listed["root"]["props"]["searchBarAccessory"]
            assert [n["props"]["value"] for n in picker["children"]] == ["", "Structs", "Traits"]
            assert titles(running.act(session, picker["props"]["actionId"], value="Traits")) == ["Digest"]
            assert problem(running.search(session, "core")).startswith("Nothing found")
            listed = running.search(session, "")
            listed = running.act(session, listed["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value="")
            listed = running.search(session, "core")
            assert titles(listed) == ["Core", "Md5Core"], titles(listed)
            assert len(seen) == loads, "Filtering must not load the index again"
            running.act(session, action(listed, "Open in docs.rs", rows(listed)["Core"]))
            running.act(session, action(listed, "Copy Full Name", rows(listed)["Core"]))
            assert opened(running) == ["https://docs.rs/md-5/1.0.5/md5/block_api/struct.Core.html"], running.calls
            assert copied(running) == ["block_api::Core"], running.calls
            view = back(running, session, listed)
            assert titles(view) == ["md-5", "bare"], view
            listed = running.act(session, action(view, "View Symbols", rows(view)["bare"]))
            assert "no documentation for bare 1.0.5" in problem(listed), listed


# ---------------------------------------------------------------- go-package-search

def test_go_packages(data):
    found = [{"packagePath": "github.com/gin-gonic/gin", "modulePath": "github.com/gin-gonic/gin", "version": "v1.10.0",
              "synopsis": "Package gin is a framework.", "importedByCounts": {"packages": 120500}},
             {"packagePath": "net/http", "modulePath": "std", "version": "v1.25.0", "synopsis": ""}]
    site = Site({("pkg.go.dev", "/v1/search"):
                 lambda q: (200, {"items": None, "total": 0} if q["q"] == "nothing" else {"items": found, "total": 2})})
    with web(site) as (origin, seen):
        with port("go-package-search", data, origin) as running:
            session, view = running.open("index")
            assert titles(view) == ["Open pkg.go.dev"] and not seen, view
            assert titles(running.search(session, "nothing")) == ["Search \u201cnothing\u201d"]
            for answer in [(500, "down"), (429, "slow"), (404, "gone"), (200, "{}"), (200, "<html>")]:
                site.down["pkg.go.dev"] = answer
                view = running.search(session, f"a&b {CYRILLIC}")
                assert len(items(view)) == 1 and items(view)[0]["subtitle"].startswith("Search failed: "), view
                site.down.clear()
                view = running.act(session, action(view, "Refresh"))
                assert titles(view)[1:] == ["gin", "http"], view
            assert asked(seen[-1][3])["q"] == f"a&b {CYRILLIC}", seen[-1]
            assert notes(rows(view)["gin"]) == ["120.5k importers", "v1.10.0"], rows(view)["gin"]
            assert notes(rows(view)["http"]) == ["standard library", "v1.25.0"], rows(view)["http"]
            running.act(session, action(view, "Open in Browser", rows(view)["gin"]))
            running.act(session, action(view, "Copy Download Command", rows(view)["gin"]))
            running.act(session, action(view, "Copy Package Path", rows(view)["http"]))
            running.act(session, items(view)[0]["actionIds"][0])
            assert copied(running) == ["go get github.com/gin-gonic/gin", "net/http"], running.calls
            assert opened(running)[0] == "https://pkg.go.dev/github.com/gin-gonic/gin", running.calls
            assert opened(running)[1].startswith("https://pkg.go.dev/search?q=a%26b+%D0%BF"), running.calls


# ---------------------------------------------------------------- libraries-io

KEY = "secret-key-123"


def libraries_site(package=None):
    package = package or {
        "name": "@scope/left-pad", "platform": "NPM", "description": "Pads text", "homepage": "https://left.example",
        "repository_url": "https://github.com/x/left-pad", "package_manager_url": "https://www.npmjs.com/package/left-pad",
        "latest_download_url": "https://registry.npmjs.org/left-pad/-/left-pad-1.3.0.tgz",
        "versions": [{"number": n, "published_at": "2018-04-09T01:00:00Z", "spdx_expression": "MIT"} for n in ("1.9.0", "1.10.0")]}

    def guarded(answer):
        return lambda q: (200, answer(q)) if q.get("api_key") == KEY else (403, {"error": f"bad key {q.get('api_key')}"})

    return Site({
        ("libraries.io", "/api/search"): guarded(lambda q: [] if q["q"] == "nothing" else
                                                 [package] if q["page"] != "1" else [dict(package, name=f"p{n}") for n in range(29)] + [package]),
        ("libraries.io", "/api/platforms"): guarded(lambda _: [
            {"name": "NPM", "project_count": 5000000, "homepage": "https://www.npmjs.com", "default_language": "JavaScript"},
            {"name": "Go", "project_count": 10, "homepage": "https://pkg.go.dev", "default_language": "Go"}]),
        ("libraries.io", "/api/subscriptions"): guarded(lambda _: [{"project": package}, {"project": None}]),
        ("libraries.io", "/api/NPM/%40scope%2Fleft-pad/latest/dependencies"): guarded(lambda _: {"dependencies": [
            {"name": "tape", "requirements": "^4", "kind": "Development"},
            {"name": "core", "requirements": "~1", "kind": "runtime", "outdated": True}]}),
    })


def test_libraries_io_needs_a_key(data):
    with web(libraries_site()) as (origin, seen):
        with port("libraries-io", data, origin, {**EFFECTS, "host.settings.open": True}) as running:
            for command in ["search-packages", "show-platforms", "show-subscriptions"]:
                session, view = running.open(command)
                assert "Add your Libraries.io API key" in markdown(view) and not seen, view
                running.act(session, action(view, "Open Settings"))
                assert running.calls[-1] == ("host.settings.open", {"section": "extensions"}), running.calls
                assert "API key" in markdown(running.act(session, action(view, "Refresh")))
            # A wrong key is named as the cause, and never repeated.
            session, view = running.open("show-platforms", preferences={"token": "wrong-key"})
            assert "rejected the API key" in problem(view) and "wrong-key" not in json.dumps(view), view


def test_libraries_io_search(data):
    site = libraries_site()
    with web(site) as (origin, seen):
        with port("libraries-io", data, origin) as running:
            session, view = running.open("search-packages", preferences={"token": KEY}, arguments={"platform": "npm"})
            assert "Type a package name" in problem(view) and not seen, view
            assert "npm" in view["root"]["props"]["searchBarPlaceholder"]
            assert problem(running.search(session, "nothing")).startswith("Nothing found")
            for answer in [(500, "down"), (429, "slow"), (404, "x"), (200, "{}")]:
                site.down["libraries.io"] = answer
                view = running.search(session, "left")
                assert "Could not load" in problem(view) and KEY not in json.dumps(view), view
                site.down.clear()
                view = running.act(session, action(view, "Refresh"))
                assert "@scope/left-pad" in titles(view), view
            assert asked(seen[-1][3]) == {"q": "left", "page": "1", "per_page": "30", "platforms": "npm", "api_key": KEY}, seen[-1]
            assert KEY not in json.dumps(view), "The key must not be part of a view"
            row = rows(view)["@scope/left-pad"]
            running.act(session, action(view, "Open Libraries.io Page", row))
            running.act(session, action(view, "Download Latest Release", row))
            running.act(session, action(view, "Copy Package Name", row))
            assert opened(running) == ["https://libraries.io/npm/%40scope%2Fleft-pad",
                                       "https://registry.npmjs.org/left-pad/-/left-pad-1.3.0.tgz"], running.calls
            assert copied(running) == ["@scope/left-pad"], running.calls
            listed = running.act(session, action(view, "Show Versions", row))
            assert titles(listed) == ["1.10.0", "1.9.0"] and notes(items(listed)[0]) == ["MIT", "Apr 9, 2018"], listed
            assert titles(running.search(session, "1.9")) == ["1.9.0"]
            view = back(running, session, listed)
            site.down["libraries.io"] = (500, "down")
            listed = running.act(session, action(view, "Show Dependencies", rows(view)["@scope/left-pad"]))
            assert "Could not load the dependencies" in problem(listed), listed
            site.down.clear()
            listed = running.act(session, action(listed, "Refresh"))
            assert titles(listed) == ["core", "tape"] and notes(rows(listed)["core"]) == ["~1", "outdated", "runtime"], listed
            view = back(running, session, listed)
            assert len(items(view)) == 30 and view["root"]["props"]["__hasMore"] is True
            assert more(running, session)["root"]["props"]["__hasMore"] is False


def test_libraries_io_platforms_and_subscriptions(data):
    site = libraries_site()
    with web(site) as (origin, seen):
        with port("libraries-io", data, origin) as running:
            session, view = running.open("show-platforms", preferences={"token": KEY})
            assert titles(view) == ["NPM", "Go"] and notes(rows(view)["NPM"]) == ["5,000,000 packages"], view
            view = running.search(session, "javascript")
            assert titles(view) == ["NPM"] and len(seen) == 1, seen
            view = running.search(session, "")
            running.act(session, action(view, "Open Libraries.io Page", rows(view)["Go"]))
            assert opened(running) == ["https://libraries.io/Go"], running.calls
            site.down["libraries.io"] = (502, "down")
            session, view = running.open("show-subscriptions", preferences={"token": KEY})
            assert "Could not load" in problem(view), view
            site.down.clear()
            view = running.act(session, action(view, "Refresh"))
            assert titles(view) == ["@scope/left-pad"], view
            site.routes[("libraries.io", "/api/subscriptions")] = (200, [])
            view = running.act(session, action(view, "Refresh"))
            assert "not watching any packages" in problem(view), view


# ---------------------------------------------------------------- maven-central-repository

def maven_doc(group, artifact, **more_fields):
    return {"id": f"{group}:{artifact}", "g": group, "a": artifact, "latestVersion": "7.0.0", "p": "jar",
            "versionCount": 3, "timestamp": 1700000000000, **more_fields}


def test_maven_central(data):
    def search(q):
        start = int(q["start"])
        if q["q"] == "bad:(":
            return 400, "syntax"
        docs = [] if q["q"] == "nothing" else [maven_doc("com.google.inject", "guice"), maven_doc("org.x", "web", p="war")]
        if start:
            docs = [maven_doc("org.x", "web", p="war"), maven_doc("org.y", "last")]
        return 200, {"response": {"numFound": len(docs) and 25, "docs": docs}}

    site = Site({("search.maven.org", "/solrsearch/select"): search})
    with web(site) as (origin, seen):
        with port("maven-central-repository", data, origin) as running:
            session, view = running.open("search-maven-central-repository")
            assert "Advanced Search Options" in problem(view) and not seen, view
            assert problem(running.search(session, "nothing")).startswith("Nothing found")
            assert "does not understand this search" in problem(running.search(session, "bad:("))
            view = check_failures(running, site, session, "search.maven.org", "guice", "com.google.inject:guice")
            row, war = rows(view)["com.google.inject:guice"], rows(view)["org.x:web"]
            assert row["subtitle"] == "7.0.0" and notes(row)[0] == "3 versions" and "2023" in notes(row)[1], row
            for tool in ["Apache Maven", "Gradle Kotlin DSL", "Scala SBT"]:
                running.act(session, action(view, f"Copy for {tool}", row))
            running.act(session, action(view, "Copy for Apache Maven", war))
            assert copied(running)[0] == ("<dependency>\n  <groupId>com.google.inject</groupId>\n  <artifactId>guice</artifactId>\n"
                                          "  <version>7.0.0</version>\n</dependency>"), copied(running)
            assert copied(running)[1:3] == ['implementation("com.google.inject:guice:7.0.0")',
                                            'libraryDependencies += "com.google.inject" % "guice" % "7.0.0"'], copied(running)
            assert "<type>war</type>" in copied(running)[3], copied(running)
            running.act(session, action(view, "Open Artifact Page", row))
            assert opened(running) == ["https://central.sonatype.com/artifact/com.google.inject/guice"], running.calls
            view = more(running, session)
            assert titles(view) == ["com.google.inject:guice", "org.x:web", "org.y:last"], view
            assert view["root"]["props"]["__hasMore"] is False
            view = running.act(session, action(view, "Search Group ID", rows(view)["org.x:web"]))
            assert asked(seen[-1][3])["q"] == "g:org.x" and "g:org.x" in titles(view, "List.Section")[0], seen[-1]
            detail = running.act(session, action(view, "Advanced Search Options"))
            assert "`fc:" in markdown(detail), detail
            assert len(titles(back(running, session, detail))) == 2
            _, view = running.open("search-maven-central-repository", arguments={"repository": "a:guice"})
            assert asked(seen[-1][3])["q"] == "a:guice" and len(items(view)) == 2, seen[-1]


# ---------------------------------------------------------------- php-toolbox

def php(data, clipboard):
    return port("php-toolbox", data, None, {"host.clipboard.write": True, "host.clipboard.read": clipboard})


def test_php_timestamps(data):
    with php(data, {"text": " 1700000000123 "}) as running:
        session, view = running.open("timestamps")
        assert titles(view, "List.Section") == ["Input", "Today", "Past", "Future"], view
        first = items(view)[0]
        assert first["title"] == "1700000000" and first["subtitle"] == "From Your Clipboard", first
        now = next(row for row in items(view) if row["subtitle"] == "Now")
        assert abs(int(now["title"]) - time.time()) < 60, now
        running.act(session, action(view, "Copy Timestamp", first))
        running.act(session, action(view, "Copy as ISO 8601", first))
        assert copied(running)[0] == "1700000000" and copied(running)[1].startswith("2023-11-1"), running.calls
        view = running.search(session, "2026-12-25 08:30")
        typed = time.mktime((2026, 12, 25, 8, 30, 0, 0, 0, -1))
        assert items(view)[0]["title"] == str(int(typed)), items(view)[0]
        view = running.search(session, "tomorrow at 5pm")
        assert int(items(view)[0]["title"]) > time.time(), items(view)[0]
        for odd in [CYRILLIC, "9" * 400, "2026-99-99", "in 99999999999999 years"]:
            view = running.search(session, odd)
            assert items(view)[0]["title"] == "This is not a date yet", (odd, items(view)[0])
        assert items(running.search(session, ""))[0]["subtitle"] == "From Your Clipboard"


def test_php_timestamps_ignore_other_clipboard_contents(data):
    for held in ["hello 1700000000", {"text": None}, "", RuntimeError("clipboard is locked"), "17" * 9000]:
        with php(data, held) as running:
            _, view = running.open("timestamps")
            assert titles(view, "List.Section") == ["Today", "Past", "Future"], (str(held)[:40], view)


def test_php_date_formats(data):
    with php(data, "") as running:
        session, view = running.open("php-date-formats")
        assert titles(view, "List.Section")[0] == "Day" and rows(view)["Y"]["subtitle"] == "Year with four digits", view
        year = notes(rows(view)["Y"])[0].strip("\u201c\u201d")
        assert year in {time.strftime("%Y"), time.strftime("%Y", time.gmtime())}, year
        view = running.search(session, r"Y-m \a\t")
        first = items(view)[0]
        assert first["title"] == r"Y-m \a\t" and notes(first)[0].startswith(f"\u201c{year}-") and notes(first)[0].endswith(" at\u201d"), first
        running.act(session, first["actionIds"][0])
        running.act(session, action(view, "Copy Formatted Date", first))
        assert copied(running)[0] == r"Y-m \a\t" and copied(running)[1].startswith(year), running.calls
        view = running.act(session, action(view, "Add \u201c" + first["title"] + "\u201d to Favorites", first))
        assert titles(view, "List.Section")[:2] == ["Your Input", "Your Favorites"], view
        # An action extends the input; typing afterwards goes on from there.
        view = running.act(session, action(view, "Clear Input", items(view)[0]))
        view = running.act(session, action(view, "Add \u201cd\u201d to Input"))
        assert items(view)[0]["title"] == "d", items(view)[0]
        assert items(running.search(session, CYRILLIC * 40))[0]["title"].startswith("\u043f\u0440"), "Other letters are printed as they are"
    with php(data, "") as running:
        session, view = running.open("php-date-formats")
        assert titles(view, "List.Section")[0] == "Your Favorites" and items(view)[0]["title"] == r"Y-m \a\t", view
        view = running.act(session, action(view, "Remove \u201cY-m \\a\\t\u201d from Favorites"))
        assert titles(view, "List.Section")[0] == "Day", view


# ---------------------------------------------------------------- quicktype

SAMPLE = {"id": 7, "user-name": f"Ann {CYRILLIC}", "class": None, "items": [{"size": 1}, {"size": None, "tags": ["a"]}],
          "days": {"2026-01-01": {"size": 3}}, "\"$#": [1, "a"]}


def form_values(view):
    return {n["props"]["id"]: n["props"].get("value") for n in nodes(view["root"]) if n["props"].get("id")}


def test_quicktype(data):
    with port("quicktype", data, None, {"host.clipboard.write": True}) as running:
        session, view = running.open("index")
        assert form_values(view) == {"title": "EmptyModel", "textarea": "", "dropdown": "Swift"}, view
        languages = [n["props"]["value"] for n in nodes(view["root"]) if n["type"] == "Form.Dropdown.Item"]
        assert len(languages) == 19, languages
        # Unusable input is explained above the form, which keeps what was typed.
        for text, expected in [("", "Paste some JSON first"), ("{\"a\": }", "line 1, column 7"), ("[1, 2", "ends too early")]:
            view = running.act(session, action(view, "Convert"), title="Order", textarea=text, dropdown="Go")
            error = next(n["props"]["text"] for n in nodes(view["root"]) if n["type"] == "Form.Description")
            assert expected in error and form_values(view) == {"title": "Order", "textarea": text, "dropdown": "Go"}, view
        assert copied(running) == [], running.calls
        for language in languages:
            shown = running.act(session, action(view, "Convert"), title="Order", textarea=json.dumps(SAMPLE), dropdown=language)
            code = copied(running)[-1]
            assert "Order" in code and code.strip() in markdown(shown), (language, shown)
            assert "Copied" in notice(shown), shown
            before = len(copied(running))
            running.act(session, action(shown, "Copy Code"))
            assert copied(running)[before:] == [code], language
            view = back(running, session, shown)
            assert form_values(view)["dropdown"] == language and json.loads(form_values(view)["textarea"]) == SAMPLE, view


def test_quicktype_python_code_works(data):
    with port("quicktype", data, None, {"host.clipboard.write": True}) as running:
        session, view = running.open("index")
        for number, sample in enumerate([SAMPLE, [SAMPLE, {"id": 1.5}], {"1": [SAMPLE, None]}, 5, None, [[{"a": 1}]]]):
            shown = running.act(session, action(view, "Convert"), title="Order", textarea=json.dumps(sample), dropdown="Python")
            made = types.ModuleType(f"made_{number}")
            sys.modules[made.__name__] = made
            exec(compile(copied(running)[-1], "made.py", "exec"), made.__dict__)
            value = made.order_from_json(json.dumps(sample))
            again = json.loads(made.order_to_json(value))
            assert again == without_nulls(sample), (sample, again)
            view = back(running, session, shown)


def without_nulls(value):
    """Fields that can be null are left out when they are; entries of lists and maps stay."""
    if isinstance(value, list):
        return [without_nulls(entry) for entry in value]
    if isinstance(value, dict):
        is_map = all(key[:1].isdigit() for key in value)
        return {key: without_nulls(entry) for key, entry in value.items() if is_map or entry is not None}
    return value


def test_quicktype_reports_a_failed_copy(data):
    with port("quicktype", data, None, {"host.clipboard.write": RuntimeError("clipboard is locked")}) as running:
        session, view = running.open("index")
        shown = running.act(session, action(view, "Convert"), title=CYRILLIC, textarea="{\"a\": 1}", dropdown="Rust")
        assert "pub struct EmptyModel" in markdown(shown) and "not copied" in notice(shown), shown


# ---------------------------------------------------------------- react-native-directory

def library(name, **more_fields):
    return {"githubUrl": f"https://github.com/x/{name}", "npmPkg": f"@x/{name}", "ios": True, "android": True, "score": 88,
            "popularity": 0.25, "newArchitecture": True, "examples": ["https://example.org/demo"],
            "images": ["https://example.org/a.png"], "npm": {"downloads": 45678, "size": 123456},
            "github": {"name": name, "description": f"*About* {name}", "topics": ["maps"], "license": {"name": "MIT License"},
                       "urls": {"repo": f"https://github.com/x/{name}", "homepage": "https://docs.example"},
                       "stats": {"stars": 1200, "forks": 5, "issues": 0, "updatedAt": "2020-01-01T00:00:00Z"}},
            **more_fields}


def test_react_native_directory(data):
    def search(q):
        if q.get("search") == "nothing":
            return 200, {"libraries": []}
        if q["offset"] != "0":
            return 200, {"libraries": [library("maps24", unmaintained=False), library("last")]}
        return 200, {"libraries": [library(f"maps{n}", unmaintained=n == 1) for n in range(25)]}

    site = Site({("reactnative.directory", "/api/libraries"): search,
                 ("registry.npmjs.org", "/@x/maps0/latest"): (200, {"author": {"name": "Ada"}})})
    with web(site) as (origin, seen):
        with port("react-native-directory", data, origin) as running:
            session, view = running.open("search-libraries")
            assert len(items(view)) == 25 and view["root"]["props"]["isShowingDetail"] is True, view
            assert asked(seen[-1][3]) == {"order": "relevance", "direction": "descending", "offset": "0", "limit": "25"}, seen[-1]
            meta = facts(view["root"]["children"][0]["children"][0])
            assert (meta["Monthly downloads"]["text"], meta["Package size"]["text"], meta["License"]["text"]) == (
                "45,678", "123.46 kB", "MIT License"), meta
            assert meta["Updated"]["text"].endswith("years ago") and meta["Directory score"]["text"] == "88 / 100", meta
            assert notes(rows(view)["maps1"]) == ["unmaintained"]
            view = check_failures(running, site, session, "reactnative.directory", "maps", "maps0")
            row = rows(view)["maps0"]
            running.act(session, action(view, "Copy Install Command for npm", row))
            running.act(session, action(view, "Open Documentation", row))
            assert copied(running) == ["npm install @x/maps0"] and opened(running) == ["https://docs.example/"], running.calls
            view = more(running, session)
            assert len(items(view)) == 26 and view["root"]["props"]["__hasMore"] is False, titles(view)
            detail = running.act(session, action(view, "Show Details with Author", rows(view)["maps0"]))
            assert facts(detail["root"]["metadata"])["Author"]["text"] == "Ada", detail
            view = back(running, session, detail)
            detail = running.act(session, action(view, "Show Details with Author", rows(view)["last"]))
            assert facts(detail["root"]["metadata"])["Author"]["text"].startswith("Not available"), detail
            view = back(running, session, detail)
            picker = view["root"]["props"]["searchBarAccessory"]
            assert len(picker["children"]) == 6, picker
            view = running.act(session, picker["props"]["actionId"], value="windows")
            assert asked(seen[-1][3])["windows"] == "true" and asked(seen[-1][3])["search"] == "maps", seen[-1]
            view = running.act(session, action(view, "Hide Details"))
            assert view["root"]["props"]["isShowingDetail"] is False, view
            assert notes(rows(view)["maps0"]) == ["\u2605 1.2k", "45.7k/month", "Android, iOS"], rows(view)["maps0"]
            assert problem(running.search(session, "nothing")).startswith("Nothing found")
        # The choices come back, and the setting turns the order around.
        with port("react-native-directory", data, origin) as running:
            _, view = running.open("search-libraries", preferences={"libraries_sort_order": "ascending"})
            assert asked(seen[-1][3])["direction"] == "ascending" and asked(seen[-1][3])["windows"] == "true", seen[-1]
            assert view["root"]["props"]["isShowingDetail"] is False, view


# ---------------------------------------------------------------- search-composer-packagist

def test_packagist(data):
    def search(q):
        if q["q"] == "nothing":
            return 200, {"results": [], "total": 0}
        if q["page"] == "2":
            return 200, {"results": [{"name": "a/b", "description": "", "downloads": 1, "favers": 1}]}
        return 200, {"next": "https://packagist.org/search.json?page=2", "results": [
            {"name": "monolog/monolog", "description": "Logs", "repository": "https://github.com/Seldaek/monolog",
             "downloads": 900000000, "favers": 21000},
            {"name": "old/log", "description": "Old", "repository": "git@host:x", "downloads": 5, "favers": 0,
             "abandoned": "monolog/monolog"},
            {"name": "psr/log-implementation", "virtual": True}]}

    site = Site({("packagist.org", "/search.json"): search})
    with web(site) as (origin, seen):
        with port("search-composer-packagist", data, origin) as running:
            session, view = running.open("composer")
            assert "monolog" in problem(view) and not seen, view
            assert problem(running.search(session, "nothing")).startswith("Nothing found")
            view = check_failures(running, site, session, "packagist.org", "log", "monolog/monolog")
            assert titles(view) == ["monolog/monolog", "old/log"], view
            assert notes(rows(view)["old/log"])[0] == "abandoned, use monolog/monolog", rows(view)["old/log"]
            running.act(session, rows(view)["monolog/monolog"]["actionIds"][0])
            running.act(session, action(view, "Open Packagist Page", rows(view)["monolog/monolog"]))
            assert copied(running) == ["composer require monolog/monolog"], running.calls
            assert opened(running) == ["https://packagist.org/packages/monolog/monolog"], running.calls
            site.down["packagist.org"] = (500, "down")
            more(running, session, error="500")
            site.down.clear()
            view = more(running, session)
            assert titles(view) == ["monolog/monolog", "old/log", "a/b"] and view["root"]["props"]["__hasMore"] is False, view


# ---------------------------------------------------------------- search-rubygems

def test_rubygems(data):
    rails = {"name": "rails", "version": "8.0.1", "info": "Full-stack framework", "downloads": 600000000,
             "project_uri": "https://rubygems.org/gems/rails", "homepage_uri": "https://rubyonrails.org",
             "source_code_uri": "https://github.com/rails/rails", "wiki_uri": "javascript:1"}
    full = {**rails, "licenses": ["MIT"], "authors": "David", "platform": "ruby", "version_downloads": 1000,
            "version_created_at": "2024-12-13T20:00:00Z", "sha": "ab12",
            "dependencies": {"runtime": [{"name": "active_support", "requirements": "= 8.0.1"}], "development": []}}
    site = Site({("rubygems.org", "/api/v1/search.json"): lambda q: (200, {"nothing": [], "rails": [rails]}.get(
                     q["query"], [dict(rails, name=f"g{q['page']}-{n}") for n in range(30 if q["page"] == "1" else 3)])),
                 ("rubygems.org", "/api/v1/gems/rails.json"): (200, full)})
    with web(site) as (origin, seen):
        with port("search-rubygems", data, origin) as running:
            session, view = running.open("index")
            assert "rails" in problem(view) and not seen, view
            assert problem(running.search(session, "nothing")).startswith("Nothing found")
            running.search(session, "g")
            assert len(items(more(running, session))) == 33
            view = check_failures(running, site, session, "rubygems.org", "rails", "rails")
            running.act(session, action(view, "Copy Gemfile Line", rows(view)["rails"]))
            assert copied(running) == ["gem 'rails', '~> 8.0.1'"], running.calls
            listed = running.act(session, action(view, "Show Options", rows(view)["rails"]))
            assert titles(listed) == ["Show Details", "Copy Gemfile Line", "Open RubyGems Page", "Open Homepage",
                                      "Open Source Code"], titles(listed)
            listed = running.search(session, "source")
            running.act(session, action(listed, "Open in Browser", rows(listed)["Open Source Code"]))
            assert opened(running) == ["https://github.com/rails/rails"], running.calls
            listed = running.search(session, "")
            site.down["rubygems.org"] = (500, "down")
            detail = running.act(session, action(listed, "Show Details"))
            assert "Could not load this gem" in markdown(detail), detail
            site.down.clear()
            detail = running.act(session, action(detail, "Refresh"))
            assert "active\\_support" in markdown(detail) and "= 8" in markdown(detail).replace("\\", ""), markdown(detail)
            meta = facts(detail["root"]["metadata"])
            assert (meta["Licence"]["text"], meta["Downloads"]["text"], meta["Released"]["text"]) == ("MIT", "600,000,000", "Dec 13, 2024")
            listed = back(running, session, detail)
            assert "Copy Gemfile Line" in titles(listed), listed
            assert titles(back(running, session, listed)) == ["rails"]


# ---------------------------------------------------------------- swift-package-index

def swift_page(names, following=False):
    found = "".join(f"""<li><a href="/{n}"><h4>{n.split('/')[1]} &amp; co</h4><p>About it</p>
        <ul class="metadata"><li class="activity"><small>Active 3 days ago</small></li>
        <li class="stars"><small>41,000 stars</small></li></ul></a></li>""" for n in names)
    link = '<li class="next"><a href="/search?page=2">Next Page</a></li>' if following else ""
    return f"""<html><body><section class="author-results"><ul><li><a href="/x">x</a></li></ul></section>
        <section class="package-results"><ul id="package-list">{found}</ul><ul class="pagination">{link}</ul></section></body></html>"""


def test_swift_packages(data):
    def search(q):
        if q["query"] == "nothing":
            return 200, swift_page([])
        return 200, swift_page(["Alamofire/Alamofire", "x/y"], True) if q["page"] == "1" else swift_page(["x/y", "x/z", "../etc"])

    site = Site({("swiftpackageindex.com", "/search"): search})
    with web(site) as (origin, seen):
        with port("swift-package-index", data, origin) as running:
            session, view = running.open("index")
            assert "Type a package name" in problem(view) and not seen, view
            assert problem(running.search(session, "nothing")).startswith("Nothing found")
            view = check_failures(running, site, session, "swiftpackageindex.com", "http", "Alamofire & co")
            row = rows(view)["Alamofire & co"]
            assert row["subtitle"] == "About it" and notes(row) == ["41,000 stars", "Active 3 days ago", "@Alamofire"], row
            for title in ["Open Swift Package Index Page", "Open GitHub Repository", "Open Author on GitHub"]:
                running.act(session, action(view, title, row))
            assert opened(running) == ["https://swiftpackageindex.com/Alamofire/Alamofire", "https://github.com/Alamofire/Alamofire",
                                       "https://github.com/Alamofire"], running.calls
            running.act(session, action(view, "Copy Package URL", row))
            assert copied(running) == ["https://github.com/Alamofire/Alamofire.git"], running.calls
            view = more(running, session)
            assert len(items(view)) == 3 and view["root"]["props"]["__hasMore"] is False, view


# ---------------------------------------------------------------- wordpress-plugins

def test_wordpress_plugins(data):
    plugin = {"slug": "seo", "name": "SEO &#8211; Fast", "author": "<a href=\"https://a.example\">Team</a>", "version": "2.10",
              "tested": "6.7", "last_updated": "2020-01-02 3:29pm GMT", "active_installs": 5000000,
              "short_description": "Better &amp; faster", "download_link": "https://downloads.wordpress.org/plugin/seo.2.10.zip",
              "icons": {"1x": "https://ps.w.org/seo/icon.png"}, "banners": {"low": "https://ps.w.org/seo/banner.png"}}

    def api(q):
        if q["action"] == "plugin_information":
            assert q["request[slug]"] == "seo", q
            link = "https://downloads.wordpress.org/plugin/seo.{}zip"
            return 200, {"slug": "seo", "versions": {"trunk": link.format(""), "2.9": link.format("2.9."), "2.10": link.format("2.10.")}}
        found = [] if q["request[search]"] == "nothing" else [plugin] if q["request[page]"] == "1" else [dict(plugin, slug="b", name="B")]
        return 200, {"info": {"page": int(q["request[page]"]), "pages": 2 if found else 0}, "plugins": found}

    site = Site({("api.wordpress.org", "/plugins/info/1.2/"): api})
    with web(site) as (origin, _):
        with port("wordpress-plugins", data, origin) as running:
            session, view = running.open("index")
            name = "SEO \u2013 Fast"
            assert titles(view) == [name] and notes(items(view)[0]) == ["Team", "5+ million"], view
            assert problem(running.search(session, "nothing")).startswith("Nothing found")
            view = check_failures(running, site, session, "api.wordpress.org", "seo", name)
            assert titles(more(running, session)) == [name, "B"]
            view = running.search(session, "seo")
            running.act(session, action(view, "Download Version 2.10", rows(view)[name]))
            detail = running.act(session, action(view, "Show Details", rows(view)[name]))
            meta = facts(detail["root"]["metadata"])
            assert meta["Tested up to"]["text"] == "WordPress 6.7" and meta["Last updated"]["text"].endswith("years ago"), meta
            assert "Better & faster" in markdown(detail).replace("\\", "") and "banner.png" in markdown(detail), markdown(detail)
            running.act(session, action(detail, "Copy Composer Package Name"))
            running.act(session, action(detail, "Visit Plugin Page"))
            assert opened(running) == ["https://downloads.wordpress.org/plugin/seo.2.10.zip", "https://wordpress.org/plugins/seo/"]
            site.down["api.wordpress.org"] = (503, "down")
            listed = running.act(session, action(detail, "Show All Versions"))
            assert "Could not load the versions" in problem(listed), listed
            site.down.clear()
            listed = running.act(session, action(listed, "Refresh"))
            assert titles(listed) == ["2.10", "2.9", "trunk"], titles(listed)
            running.act(session, action(listed, "Copy Composer Package Entry", rows(listed)["trunk"]))
            assert copied(running) == ["wpackagist-plugin/seo", '"wpackagist-plugin/seo": "dev-trunk"'], running.calls
            listed = running.search(session, "2.9")
            assert titles(listed) == ["2.9"]
            detail = back(running, session, listed)
            assert titles(back(running, session, detail)) == [name]


if __name__ == "__main__":
    run(globals())
