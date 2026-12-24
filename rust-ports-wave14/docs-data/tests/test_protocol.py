"""Protocol tests for the docs-data lane. Run through tools/verify.py."""
import base64
import json
from pathlib import Path
import sys
from urllib.parse import parse_qs
import zlib

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
EFFECTS = {"host.shell.open": True, "host.clipboard.write": True, "host.clipboard.pasteText": True,
           "host.settings.open": True}


def port(slug, data, origin=None):
    return Port(BINS, LANE, slug, data, EFFECTS, origin)


def markdown(view):
    return view["root"]["props"]["markdown"]


def last(app):
    """The value of the newest effect: the address opened, or the text copied or pasted."""
    method, params = app.calls[-1]
    return method.rsplit(".", 1)[-1], params.get("target") or params.get("text")


def dropdown(view):
    return view["root"]["props"]["searchBarAccessory"]["props"]


def more(app, session):
    return app.request("session.call", sessionId=session, operation="extension:load-more", payload={})


class Flaky:
    """Routes that can be switched to an outage."""

    def __init__(self, routes):
        self.routes, self.answer = routes, None

    def __call__(self, *call):
        return self.answer or self.routes(*call)


# ---------------------------------------------------------------- numpy, pandas, polars

def inventory(lines):
    head = b"# Sphinx inventory version 2\n# Project: x\n# Version: 1\n# The remainder is compressed.\n"
    return head + zlib.compress("\n".join(lines).encode())


def page(name, parameters="a, b=1"):
    return f"""<!doctype html><html><body><dl class="py"><dt class="sig" id="{name}">{name.split(".", 1)[1]}({parameters})
      <a class="headerlink">#</a></dt><dd><p>About <b>{name}</b> &lt;ok&gt; Привет 🙂.</p>
      <dl class="field-list"><dt>Parameters:</dt><dd><dl><dt><strong>a</strong><span class="classifier">int</span></dt>
      <dd><p>First one.</p></dd></dl></dd></dl></dd></dl></body></html>"""


LIBRARIES = {
    "numpy-documentation-search": ("numpy-docs", "numpy.org", "/doc/stable/", "numpy", "np"),
    "pandas-documentation-search": ("pandas-docs", "pandas.pydata.org", "/docs/", "pandas", "pd"),
    "polars-documentation-search": ("polars-docs", "docs.pola.rs", "/api/python/stable/", "polars", "pl"),
}


def library_routes(host, base, package):
    names = [f"{package}.{n}" for n in ["DataFrame.join", "concat", "api.types.is_x", "linalg.join"]]

    def routes(method, seen_host, path, query, headers, body):
        assert (method, seen_host) == ("GET", host), (method, seen_host)
        if path == base + "objects.inv":
            return 200, inventory([f"{n} py:function 1 reference/{n}.html#$ -" for n in names] + ["x std:doc 1 x.html -"])
        name = path.removeprefix(base + "reference/").removesuffix(".html")
        return (200, page(name)) if name in names else (404, "none")

    return Flaky(routes)


def library(data, slug, hides_api, frame):
    command, host, base, package, alias = LIBRARIES[slug]
    routes = library_routes(host, base, package)
    with web(routes) as (origin, seen), port(slug, data, origin) as app:
        session, view = app.open(command)
        assert (f"{alias}.api.types.is_x" in titles(view)) != hides_api, titles(view)
        view = app.search(session, f"{alias}.concat")
        assert titles(view) == [f"{alias}.concat"], titles(view)
        view = app.search(session, "join")
        assert titles(view)[0] in (f"{alias}.linalg.join", frame), titles(view)
        assert len(titles(view)) == 2
        assert items(view)[0]["accessories"] == [{"text": "function"}]
        app.act(session, action(view, "Copy Item Name", next(i for i in items(view) if i["title"] == frame)))
        assert last(app) == ("write", frame)
        row = next(i for i in items(view) if i["id"].endswith("DataFrame.join"))
        view = app.act(session, action(view, "View Full Documentation", row))
        text = markdown(view)
        assert f"{frame}(a, b=1)" in text and "Привет 🙂" in text and "\\<ok\\>" in text, text
        assert "## Parameters\n\n- **a** `int`\n\n  First one" in text, text
        app.act(session, action(view, "Copy Signature"))
        assert last(app) == ("write", f"{frame}(a, b=1)")
        app.act(session, action(view, "Open in Browser"))
        anchor = "" if package == "numpy" else f"#{package}.DataFrame.join"
        assert last(app) == ("open", f"https://{host}{base}reference/{package}.DataFrame.join.html{anchor}")
        view = app.act(session, view["root"]["props"]["backActionId"])
        assert len(titles(view)) == 2 and view["root"]["props"]["searchText"] == "join"
        # The list is stored: other searches do not download it again.
        assert sum(call[2].endswith("objects.inv") for call in seen) == 1
        view = app.search(session, "нет такого 🙂")
        assert "No matching" in items(view, "List.EmptyView")[0]["title"]
        app.search(session, "x" * 5000)


def test_numpy(data):
    library(data, "numpy-documentation-search", False, "np.DataFrame.join")


def test_pandas(data):
    library(data, "pandas-documentation-search", True, "df.join")


def test_polars(data):
    library(data, "polars-documentation-search", True, "df.join")


def test_full_names_and_api_items_are_a_preference(data):
    routes = library_routes("pandas.pydata.org", "/docs/", "pandas")
    with web(routes) as (origin, _), port("pandas-documentation-search", data, origin) as app:
        _, view = app.open("pandas-docs", preferences={"useShortPrefix": False, "hideApiItems": False})
        assert "pandas.api.types.is_x" in titles(view) and "pandas.DataFrame.join" in titles(view)


def test_library_failure_then_recovery(data):
    for slug, (command, host, base, package, alias) in LIBRARIES.items():
        routes = library_routes(host, base, package)
        with web(routes) as (origin, _), port(slug, data / slug, origin) as app:
            for answer in [(500, "x"), (429, "x"), (404, "x"), (200, "<html>not an inventory"), (200, "")]:
                routes.answer = answer
                session, view = app.open(command)
                empty = items(view, "List.EmptyView")[0]
                assert "not available" in empty["title"] and empty["description"], empty
            app.act(session, action(view, "Open Settings"))
            assert app.calls[-1] == ("host.settings.open", {"section": "extensions"})
            routes.answer = None
            view = app.act(session, action(view, "Refresh"))
            assert f"{alias}.concat" in titles(view), titles(view)
            # A page that fails has its own screen, and Refresh there loads the page.
            routes.answer = (503, "x")
            row = next(i for i in items(view) if i["title"] == f"{alias}.concat")
            view = app.act(session, action(view, "View Full Documentation", row))
            assert "503" in markdown(view)
            app.act(session, action(view, "Refresh"))
            routes.answer = None
            view = app.refresh(session)
            assert f"{alias}.concat(a, b=1)" in markdown(view)
            # Later, the stored copies are used and the reason is shown.
            routes.answer = (500, "x")
            view = app.act(session, view["root"]["props"]["backActionId"])
            view = app.refresh(session)
            assert titles(view)[0] == "Not everything is up to date" and f"{alias}.concat" in titles(view)


def test_local_docs(data):
    for slug, (command, _, _, package, alias) in LIBRARIES.items():
        folder = data / f"{package} docs"
        root = folder / "3.1"
        (root / "reference").mkdir(parents=True)
        lines = [f"{package}.concat py:function 1 reference/{package}.concat.html#$ -",
                 f"{package}.escape py:function 1 ../../secret.html#$ -"]
        (root / "objects.inv").write_bytes(inventory(lines))
        (root / "reference" / f"{package}.concat.html").write_text(page(f"{package}.concat"), encoding="utf-8")
        (folder / "stable").write_text("3.1\n")  # A link, unpacked as a text file.
        (data / "secret.html").write_text(page(f"{package}.escape"), encoding="utf-8")
        source = "documentationSource" if package == "polars" else "documentationSourceMode"
        with web(lambda *_: (500, "the site must not be asked")) as (origin, seen), port(slug, data / slug, origin) as app:
            session, view = app.open(command, preferences={source: "local"})
            assert "Local Docs Directory" in items(view, "List.EmptyView")[0]["description"]
            assert action(view, "Open Settings")
            _, view = app.open(command, preferences={source: "local", "localDocsDirectory": str(data / "missing")})
            assert "objects.inv" in items(view, "List.EmptyView")[0]["description"]
            session, view = app.open(command, preferences={source: "local", "localDocsDirectory": str(folder)})
            assert titles(view) == [f"{alias}.concat", f"{alias}.escape"]
            found = app.act(session, action(view, "View Full Documentation", items(view)[0]))
            assert f"{alias}.concat(a, b=1)" in markdown(found)
            view = app.act(session, found["root"]["props"]["backActionId"])
            # A page outside the folder is not read, even when the list names it.
            found = app.act(session, action(view, "View Full Documentation", items(view)[1]))
            assert "unusable address" in markdown(found), markdown(found)
            assert not seen


def test_local_docs_help_when_the_site_is_down(data):
    folder = data / "docs"
    (folder / "stable").mkdir(parents=True)
    (folder / "stable" / "objects.inv").write_bytes(inventory(["numpy.concat py:function 1 a.html#$ -"]))
    routes = Flaky(lambda *_: (500, "x"))
    with web(routes) as (origin, seen), port("numpy-documentation-search", data / "x", origin) as app:
        _, view = app.open("numpy-docs", preferences={"documentationSourceMode": "local", "localDocsDirectory": str(folder)})
        assert titles(view) == ["np.concat"] and not seen
        # Online, the folder helps out when the site is down.
        _, view = app.open("numpy-docs", preferences={"localDocsDirectory": str(folder)})
        assert titles(view) == ["Not everything is up to date", "np.concat"] and seen, titles(view)


# ---------------------------------------------------------------- LAPACK and BLAS

DGEMM = """*> \\brief \\b DGEMM
*
*       SUBROUTINE DGEMM(TRANSA, A,
*                        C)
*
*> \\par Purpose:
*  =============
*>
*> \\verbatim
*> DGEMM multiplies *matrices*.
*> \\endverbatim
*
*> \\param[in] TRANSA
*> \\verbatim
*>          TRANSA is CHARACTER*1
*>          The operation.
*> \\endverbatim
*
*> \\param[in,out] C
*> \\verbatim
*>          C is DOUBLE PRECISION array
*> \\endverbatim
      SUBROUTINE DGEMM(TRANSA, A, C)
      END
"""
SECTIONS = """var indexSectionsWithContent =
{
  0: "_abcdefg",
  4: "_acdfgh"
};
var indexSectionNames =
{
  0: "all",
  4: "functions",
};
"""


def lapack(method, host, path, query, headers, body):
    if host == "api.github.com":
        folder = path.rsplit(":", 1)[1]
        files = {"BLAS/SRC": ["dgemm.f", "dgemmtr.f", "Makefile"], "SRC": ["dgesv.f", "zhetrf_rk.f"]}[folder]
        return 200, {"tree": [{"path": f, "type": "blob"} for f in files], "truncated": False}
    if (host, path) == ("raw.githubusercontent.com", "/Reference-LAPACK/lapack/master/BLAS/SRC/dgemm.f"):
        return 200, DGEMM
    if (host, path) == ("netlib.org", "/lapack/explore-html/search/searchdata.js"):
        return 200, SECTIONS
    if (host, path) == ("netlib.org", "/lapack/explore-html/search/functions_3.js"):
        return 200, "var searchData=\n[\n ['dgemm_1',['dgemm',['../dd/d09/group__gemm.html#ga1',1,'dgemm.f']]],\n];"
    return 404, "none"


def test_lapack(data):
    with web(lapack) as (origin, _), port("lapack-blas-documentation-search", data, origin) as app:
        session, view = app.open("lapack-blas-docs")
        sections = [n["props"]["title"] for n in nodes(view["root"]) if n["type"] == "List.Section"]
        assert sections[:3] == ["BLAS Level 1", "BLAS Level 2", "BLAS Level 3"] and "Singular values" in sections
        assert len(titles(view)) == 30
        view = app.search(session, "hermitian zhetrf")
        assert "No matching" in items(view, "List.EmptyView")[0]["title"]
        assert titles(app.search(session, "zhetrf")) == ["zhetrf_rk"]
        view = app.search(session, "GEMM")
        assert titles(view) == ["dgemm", "dgemmtr", "sgemm"], titles(view)
        app.act(session, action(view, "Copy Function Signature", items(view)[0]))
        assert last(app) == ("write", "dgemm(transa, c)")
        app.act(session, action(view, "Open in Browser", items(view)[0]))
        assert last(app) == ("open", "https://netlib.org/lapack/explore-html/dd/d09/group__gemm.html#ga1")
        # Not in the site's index: the source file is the next best page.
        app.act(session, action(view, "Open in Browser", items(view)[1]))
        assert last(app) == ("open", "https://github.com/Reference-LAPACK/lapack/blob/master/BLAS/SRC/dgemmtr.f")
        view = app.act(session, action(view, "View Full Documentation", items(view)[0]))
        text = markdown(view)
        assert "SUBROUTINE DGEMM(TRANSA, A, C)" in text and "DGEMM multiplies \\*matrices\\*" in text, text
        assert "**C**, input and output, `DOUBLE PRECISION array`" in text, text
        app.act(session, action(view, "Copy URL"))
        assert last(app)[1].endswith("#ga1")
        view = app.act(session, view["root"]["props"]["backActionId"])
        assert len(titles(view)) == 3


def test_lapack_failure_then_recovery(data):
    routes = Flaky(lapack)
    with web(routes) as (origin, _), port("lapack-blas-documentation-search", data, origin) as app:
        for answer in [(403, "x"), (200, "{}"), (200, "not json")]:
            routes.answer = answer
            session, view = app.open("lapack-blas-docs")
            assert len(titles(view)) == 31 and "common routines" in items(view)[0]["subtitle"], items(view)[0]
        view = app.search(session, "dgemm")
        row = next(i for i in items(view) if i["title"] == "dgemm")
        view = app.act(session, action(view, "View Full Documentation", row))
        assert "Choose Refresh" in markdown(view)
        routes.answer = None
        view = app.act(session, action(view, "Refresh"))
        assert "## Arguments" in markdown(view)
        view = app.act(session, view["root"]["props"]["backActionId"])
        view = app.refresh(session)
        assert titles(view) == ["dgemm", "dgemmtr"], titles(view)


# ---------------------------------------------------------------- CSS-Tricks

WP = "https://css-tricks.com/wp-json/wp/v2/"


def css_tricks(method, host, path, query, headers, body):
    assert host == "css-tricks.com"
    fields = parse_qs(query)
    if path == "/wp-json/wp/v2/search":
        if fields["search"] == ["nothing"]:
            return 200, []
        number = int(fields["page"][0])
        rows = [{"id": n, "title": f"Grid &amp; {n}", "url": f"https://css-tricks.com/a-{n}/", "type": "post",
                 "subtype": "post", "_links": {"self": [{"href": f"{WP}posts/{n}"}]}}
                for n in (range(1, 21) if number == 1 else [20, 21])]
        return 200, rows
    if path.startswith("/wp-json/wp/v2/posts/"):
        return 200, {"date": "2026-02-03T00:00:00", "link": "https://css-tricks.com/a-1/", "title": {"rendered": "Grid &amp; 1"},
                     "excerpt": {"rendered": "<p>In short.</p>"},
                     "content": {"rendered": "<h2>Long</h2><script>x()</script><pre rel='CSS'><code>a{b:c}</code></pre>"
                                             "<p>See <a href='/b/'>b</a> and <a href='javascript:x'>c</a></p>"},
                     "jetpack_featured_media_url": "https://i0.wp.com/p.png?fit=1200"}
    return 404, {}


def test_css_tricks(data):
    with web(css_tricks) as (origin, seen), port("css-tricks", data, origin) as app:
        session, view = app.open("search-css-tricks")
        assert items(view, "List.EmptyView")[0]["title"] == "Search CSS-Tricks" and not seen
        view = app.search(session, "grid & flex")
        assert "search=grid%20%26%20flex" in seen[-1][3]
        assert len(titles(view)) == 20 and titles(view)[0] == "Grid & 1" and view["root"]["props"]["__hasMore"]
        view = more(app, session)
        assert len(titles(view)) == 21 and not view["root"]["props"]["__hasMore"]
        app.act(session, action(view, "Open in Browser", items(view)[0]))
        assert last(app) == ("open", "https://css-tricks.com/a-1/")
        view = app.act(session, action(view, "View Details", items(view)[0]))
        text = markdown(view)
        assert "In short" in text and "](https://i0.wp.com/p.png?fit=600%2C300&ssl=1)" in text and "Long" not in text, text
        view = app.act(session, action(view, "Show Full Article"))
        text = markdown(view)
        assert "## Long\n\n```css\na{b:c}\n```\n\nSee [b](https://css-tricks.com/b/) and c" in text, text
        view = app.act(session, action(view, "Only Show Excerpt"))
        assert "In short" in markdown(view)
        assert len(titles(app.act(session, view["root"]["props"]["backActionId"]))) == 21
        view = app.search(session, "nothing")
        assert items(view, "List.EmptyView")[0]["title"] == "Nothing found"


def test_css_tricks_failure_then_recovery(data):
    routes = Flaky(css_tricks)
    with web(routes) as (origin, _), port("css-tricks", data, origin) as app:
        session, _ = app.open("search-css-tricks")
        for answer in [(500, "x"), (429, "x"), (200, "<html>"), (200, {"code": "error"})]:
            routes.answer = answer
            view = app.search(session, "grid")
            assert items(view, "List.EmptyView")[0]["title"] == "CSS-Tricks did not answer"
        routes.answer = None
        view = app.act(session, action(view, "Refresh"))
        assert len(titles(view)) == 20
        routes.answer = (502, "x")
        view = more(app, session)
        assert titles(view)[0] == "Could not load more" and len(titles(view)) == 21
        routes.answer = None
        view = more(app, session)
        assert len(titles(view)) == 21 and "Could not load more" not in titles(view)
        routes.answer = (404, "x")
        view = app.act(session, action(view, "View Details", items(view)[0]))
        assert "Choose Refresh" in markdown(view)
        routes.answer = None
        assert "In short" in markdown(app.act(session, action(view, "Refresh")))


# ---------------------------------------------------------------- Planning Center

def planning(method, host, path, query, headers, body):
    assert host == "api.planningcenteronline.com"
    parts = path.strip("/").split("/")
    assert parts[1:3] == ["v2", "documentation"], path
    app = parts[0]
    if len(parts) == 4:
        names = {"people": ["Person", "BackgroundCheck"], "services": [f"Thing{n}" for n in range(120)]}.get(app, ["Organization"])
        vertices = [{"type": "Vertex", "id": "background_check" if n == "BackgroundCheck" else n.lower(),
                     "attributes": {"name": n, "description": f"About {n}"}} for n in names]
        return 200, {"data": {"relationships": {"vertices": {"data": vertices}}}}
    return 200, {"data": {"attributes": {"name": "Person", "description": "A *member*", "path": "https://x.example/people",
                                         "collection_only": False, "resource_only": False, "example": "{\"id\": \"1\"}"},
                          "relationships": {"attributes": {"data": [{"attributes": {"name": "age", "type_annotation": {"name": "integer"}}}]},
                                            "permissions": {"data": {"attributes": {"can_create": True}}}}}}


def test_planning_center(data):
    with web(planning) as (origin, seen), port("planning-center-api-docs", data, origin) as app:
        session, view = app.open("search-docs")
        assert len(titles(view)) == 100 and view["root"]["props"]["__hasMore"]
        assert len(seen) == 11 and any(c[2] == "/people/v2/documentation/2026-06-04" for c in seen)
        view = more(app, session)
        assert len(titles(view)) > 100
        view = app.act(session, dropdown(view)["actionId"], value="people")
        assert titles(view) == ["Background Check", "Person"] and dropdown(view)["value"] == "people"
        view = app.act(session, dropdown(view)["actionId"], value="all")
        view = app.search(session, "bg check")
        assert titles(view) == ["Background Check"]
        view = app.search(session, "person")
        row = items(view)[0]
        assert row["actionIds"][0] == action(view, "Open in Browser", row)
        app.act(session, row["actionIds"][0])
        assert last(app) == ("open", "https://api.planningcenteronline.com/docs/apps/people/versions/2026-06-04/vertices/person")
        app.act(session, action(view, "Copy Docs as Markdown", row))
        kind, text = last(app)
        assert kind == "write" and text.startswith("# Person\n") and "A *member*" in text and "- Create: `POST https://x.example/people`" in text, text
        view = app.act(session, action(view, "View Documentation", row))
        assert "A \\*member\\*" in markdown(view) and "| `age` | integer |" in markdown(view)
        view = app.act(session, view["root"]["props"]["backActionId"])
        view = app.search(session, "authentication")
        app.act(session, action(view, "Open in Browser", items(view)[0]))
        assert last(app) == ("open", "https://api.planningcenteronline.com/docs/overview/authentication")
        # The other choice for Enter, and an older version.
        session, view = app.open("search-docs", preferences={"defaultAction": "copy-markdown", "peopleVersion": "2018-08-01"})
        person = next(i for i in items(view) if i["title"] == "Person")
        assert person["actionIds"][0] == action(view, "Copy Docs as Markdown", person)
        assert any(c[2] == "/people/v2/documentation/2018-08-01" for c in seen)


def test_planning_center_failure_then_recovery(data):
    down = {"people"}

    def routes(*call):
        app = call[2].split("/")[1]
        if app in down or "all" in down:
            return 400, {"errors": [{"title": "Invalid Version"}]}
        return planning(*call)

    with web(routes) as (origin, _), port("planning-center-api-docs", data, origin) as app:
        session, view = app.open("search-docs")
        assert titles(view)[0] == "Not everything is up to date" and "People" in items(view)[0]["subtitle"]
        assert "Organization" in titles(view) and "Person" not in titles(view)
        down.clear()
        view = app.act(session, action(view, "Refresh"))
        assert "Person" in titles(view) and "Not everything is up to date" not in titles(view)
        down.add("all")
        view = app.search(session, "person")
        app.act(session, action(view, "Copy Docs as Markdown", items(view)[0]), error="HTTP 400")
        view = app.act(session, action(view, "View Documentation", items(view)[0]))
        assert "HTTP 400" in markdown(view)
        down.clear()
        assert "## Endpoints" in markdown(app.act(session, action(view, "Refresh")))


# ---------------------------------------------------------------- Roblox

ENGINE = """# Engine
## Ephemeral Methods
- [`A:B`](/docs/reference/engine/classes/A.md): no
## Classes (2)

- [Part](/docs/reference/engine/classes/Part.md): A common `Class.BasePart|brick`.
- [TweenService](/docs/reference/engine/classes/TweenService.md): Makes tweens.
## Enums (1)
- [PartType](/docs/reference/engine/enums/PartType.md): Shapes.
"""
GUIDES = "# Docs\n## Parts\n- [Parts](/docs/en-us/parts.md)\n- [Use parts](/docs/en-us/parts/use.md)\n"
PART = """---
name: Part
type: class
---

# Class: Part

A [brick](/docs/en-us/parts.md).

### Property: Part.Shape

The *shape*.

### Method: Part:Other

Else.
"""


def roblox(method, host, path, query, headers, body):
    assert host == "create.roblox.com"
    if path == "/docs/reference/engine/llms.txt":
        return 200, ENGINE
    if path == "/docs/llms.txt":
        return 200, GUIDES
    if path == "/docs/api/search":
        base = "https://create.roblox.com/docs/en-us/reference/engine/classes/Part.md"
        return 200, {"results": [{"title": "Part", "url": base, "summary": "x", "type": "LuaApi"},
                                 {"title": "Part.Shape", "url": base + "#Shape", "summary": "Of a `Class.Part`.", "type": "LuaApi"},
                                 {"title": "A thread", "url": "https://devforum.roblox.com/t/x/1", "summary": "", "type": "DevForum"}]}
    return (200, PART) if path == "/docs/reference/engine/classes/Part.md" else (404, "none")


def test_roblox(data):
    with web(roblox) as (origin, seen), port("roblox-creator-docs", data, origin) as app:
        session, view = app.open("creator-docs")
        assert items(view, "List.EmptyView")[0]["title"] == "Start Searching"
        view = app.search(session, "part")
        assert titles(view) == ["Part", "PartType", "Part.Shape", "Parts", "Use parts"], titles(view)
        assert view["root"]["props"]["isShowingDetail"] is True and items(view)[0]["icon"]
        assert "A common brick" in items(view, "List.Item.Detail")[0]["markdown"]
        app.act(session, items(view)[2]["actionIds"][0])
        assert last(app) == ("open", "https://create.roblox.com/docs/reference/engine/classes/Part#Shape")
        view = app.act(session, action(view, "Hide Detail", items(view)[0]))
        assert view["root"]["props"]["isShowingDetail"] is False and items(view)[0]["subtitle"] == "A common brick."
        member = app.act(session, action(view, "Read Page", items(view)[2]))
        assert markdown(member) == "### Property: Part.Shape\n\nThe *shape*.", markdown(member)
        view = app.act(session, member["root"]["props"]["backActionId"])
        whole = app.act(session, action(view, "Read Page", items(view)[0]))
        assert markdown(whole).startswith("# Class: Part") and "](https://create.roblox.com/docs/en-us/parts)" in markdown(whole)
        view = app.act(session, whole["root"]["props"]["backActionId"])
        lists = sum(c[2].endswith("llms.txt") for c in seen)
        app.act(session, action(view, "Clear Cache & Refresh", items(view)[0]))
        assert sum(c[2].endswith("llms.txt") for c in seen) == lists + 2
        app.search(session, "🙂" * 300)


def test_roblox_icons_can_be_hidden(data):
    with web(roblox) as (origin, _), port("roblox-creator-docs", data, origin) as app:
        for hidden in (False, True):
            session, _ = app.open("creator-docs", preferences={"hideIcons": hidden})
            view = app.search(session, "part")
            assert items(view) and all(("icon" in item) != hidden for item in items(view))


def test_roblox_failure_then_recovery(data):
    routes = Flaky(roblox)
    with web(routes) as (origin, _), port("roblox-creator-docs", data, origin) as app:
        for answer in [(500, "x"), (200, "<html>"), (404, "x")]:
            routes.answer = answer
            session, view = app.open("creator-docs")
            assert items(view, "List.EmptyView")[0]["title"] == "Creator Docs did not load"
        routes.answer = None
        view = app.act(session, action(view, "Refresh"))
        assert items(view, "List.EmptyView")[0]["title"] == "Start Searching"
        # Without the site's search, the stored lists still answer.
        routes.answer = (429, "x")
        view = app.search(session, "part")
        assert titles(view) == ["Part", "PartType", "Parts", "Use parts", "Methods and properties are missing"], titles(view)
        page = app.act(session, action(view, "Read Page", items(view)[0]))
        assert "rate limiting" in markdown(page)
        routes.answer = None
        page = app.act(session, action(page, "Refresh"))
        assert "# Class: Part" in markdown(page)
        app.act(session, page["root"]["props"]["backActionId"])
        assert "Part.Shape" in titles(app.refresh(session))


# ---------------------------------------------------------------- Badges

ICONS = [{"title": "Rust", "slug": "rust", "hex": "000000"}, {"title": ".NET", "slug": "dotnet", "hex": "512BD4"},
         {"title": "Snap", "slug": "snap", "hex": "FFFC00", "aliases": {"aka": ["Ghost"]}}]


def badges(method, host, path, query, headers, body):
    assert host == "cdn.jsdelivr.net", host
    if path == "/npm/simple-icons/data/simple-icons.json":
        return 200, ICONS
    if path == "/npm/simple-icons/icons/rust.svg":
        return 200, '<svg role="img" viewBox="0 0 24 24"><path d="M0 0"/></svg>'
    return 404, "none"


def test_static_badge(data):
    with port("badges", data) as app:
        session, view = app.open("createStaticBadge")
        first = "https://img.shields.io/badge/label-message-blue"
        assert f"![Badge]({first})" in markdown(view)
        view = app.act(session, action(view, "Edit Badge"))
        fields = {n["props"]["id"]: n["props"] for n in nodes(view["root"]) if n["props"].get("id")}
        assert fields["label"]["value"] == "label" and fields["style"]["value"] == "flat"
        app.act(session, action(view, "Save Badge"), label="", message="", error="Type a label")
        view = app.act(session, action(view, "Save Badge"), label="сборка", message="a-b_c", color="#4C1", labelColor="",
                       logoColor="", logoSize="default", style="for-the-badge")
        link = "https://img.shields.io/badge/%D1%81%D0%B1%D0%BE%D1%80%D0%BA%D0%B0-a--b__c-4C1?style=for-the-badge"
        assert link in markdown(view), markdown(view)
        app.act(session, action(view, "Copy URL to Clipboard"))
        assert last(app) == ("write", link)
        app.act(session, action(view, "Get Badge3D Model"))
        model, _, query = last(app)[1].partition("?")
        assert model == "https://3d.shields.io/" and parse_qs(query) == {"badgeUrl": [link]}
        app.act(session, action(view, "API Documentation"))
        assert last(app) == ("open", "https://shields.io/badges")
    with port("badges", data) as app:
        session, view = app.open("createStaticBadge")
        assert link in markdown(view)  # Kept from the last time.
        assert first in markdown(app.act(session, action(view, "Reset")))


def test_reset_on_copy(data):
    with port("badges", data) as app:
        session, view = app.open("createStaticBadge", preferences={"resetOnCopy": True})
        view = app.act(session, action(view, "Edit Badge"))
        view = app.act(session, action(view, "Save Badge"), label="x", message="y", color="red")
        reply = app.act(session, action(view, "Copy URL to Clipboard"))
        assert last(app)[1].endswith("/x-y-red")
        assert "label-message-blue" in markdown(reply), reply
        assert reply["effects"][0]["title"] == "Badge URL copied"


def test_dynamic_and_endpoint_badges(data):
    with port("badges", data) as app:
        session, view = app.open("createDynamicBadge")
        assert "/badge/dynamic/json?url=" in markdown(view)
        view = app.act(session, action(view, "Edit Badge"))
        app.act(session, action(view, "Save Badge"), url="ftp://x", query="a", error="https://")
        app.act(session, action(view, "Save Badge"), url="https://a.example/x.toml", query="", error="Query is required")
        view = app.act(session, action(view, "Save Badge"), type="toml", url="https://a.example/x.toml", query="$.v", prefix="v", label="")
        assert "/badge/dynamic/toml?url=https%3A%2F%2Fa.example%2Fx.toml&query=%24.v&prefix=v\n" in markdown(view), markdown(view)
        app.act(session, action(view, "API Documentation"))
        assert last(app)[1] == "https://shields.io/badges/dynamic-toml-badge"
        session, view = app.open("createEndpointBadge")
        assert "https://img.shields.io/endpoint?url=" in markdown(view)
        view = app.act(session, action(view, "Edit Badge"))
        view = app.act(session, action(view, "Save Badge"), url="https://a.example/badge", label="ok")
        app.act(session, action(view, "Copy URL to Clipboard"))
        assert last(app)[1] == "https://img.shields.io/endpoint?url=https%3A%2F%2Fa.example%2Fbadge&label=ok"


def test_social_badge_and_logos_recover_from_a_failure(data):
    routes = Flaky(badges)
    with web(routes) as (origin, _), port("badges", data, origin) as app:
        session, view = app.open("createSocialBadge")
        assert "/badge/Raycast-FF6363?logo=raycast&logoColor=fff" in markdown(view)
        for answer in [(500, "x"), (200, "[]"), (200, "<html>")]:
            routes.answer = answer
            shown = app.act(session, action(view, "Choose Logo"))
            assert items(shown, "List.EmptyView")[0]["title"] == "The logo list did not load"
            view = app.act(session, shown["root"]["props"]["backActionId"])
        view = app.act(session, action(view, "Choose Logo"))
        routes.answer = None
        view = app.act(session, action(view, "Refresh"))
        assert titles(view) == ["Rust", ".NET", "Snap"]
        assert titles(app.search(session, "ghost")) == ["Snap"]
        view = app.search(session, "rust")
        view = app.act(session, action(view, "Use This Logo", items(view)[0]))
        assert "/badge/Rust-000000?logo=rust&logoColor=fff" in markdown(view), markdown(view)
        routes.answer = (503, "x")
        app.act(session, action(view, "Embed Logo as Base64"), error="503")
        routes.answer = None
        view = app.act(session, action(view, "Embed Logo as Base64"))
        encoded = parse_qs(markdown(view).split("?", 1)[1].split(")")[0])["logo"][0].removeprefix("data:image/svg+xml;base64,")
        assert base64.b64decode(encoded).startswith(b'<svg fill="#fff" role="img"')
        view = app.act(session, action(view, "Use Logo Name"))
        assert "logo=rust&" in markdown(view)
        view = app.act(session, action(view, "Remove Logo"))
        assert markdown(view).count("logo") == 0
        view = app.act(session, action(view, "Edit Badge"))
        view = app.act(session, action(view, "Save Badge"), label="Rust", style="social")
        assert "/badge/Rust-message-000000?style=social" in markdown(view)


# ---------------------------------------------------------------- Django Packages

DJANGO = "https://djangopackages.org/api/v4/"


def django(method, host, path, query, headers, body):
    assert host == "djangopackages.org", host
    if path == "/api/v4/categories/":
        return 200, {"results": [{"id": 1, "title": "App", "slug": "apps"}, {"id": 2, "title": "Other", "slug": "other"}]}
    if path == "/api/v4/search/":
        word = parse_qs(query)["q"][0]
        rows = [{"slug": f"{word}-{n}", "title": f"{word} {n}", "category": "App" if n % 2 else "Other", "repo_watchers": 1000 + n,
                 "item_type": "package", "description": "Web API 🎸"} for n in range(30)]
        return 200, [] if word == "nothing" else rows + rows[:3] + [{"slug": "forms", "title": "Forms", "item_type": "grid"}]
    if path in ("/api/v4/packages/rest-0/", "/api/v4/packages/rest-1/"):
        bare = path.endswith("1/")
        return 200, {"title": "REST *0*", "slug": "rest-0", "category": DJANGO + "categories/1/", "repo_watchers": 30299,
                     "grids": [DJANGO + "grids/79/", "https://evil.example/x", DJANGO + "grids/80/"], "pypi_version": "3.1",
                     "repo_url": "" if bare else "https://github.com/a/b", "documentation_url": "docs.example/x",
                     "pypi_url": None, "participants": json.dumps([f"p{n}" for n in range(14)]),
                     "last_updated": "2026-12-01T00:00:00-05:00", "commits_over_52": [1, 2], "repo_description": "For APIs"}
    if path == "/api/v4/categories/1/":
        return 200, {"title": "App", "slug": "apps"}
    if path == "/api/v4/grids/79/":
        return 200, {"title": "REST", "slug": "rest"}
    return 404, {"detail": "Not found."}


def test_django_packages(data):
    with web(django) as (origin, seen), port("djangopackages", data, origin) as app:
        session, view = app.open("search-packages")
        assert items(view, "List.EmptyView")[0]["title"] == "Search Django packages"
        view = app.search(session, "rest")
        assert len(titles(view)) == 20 and items(view)[0]["accessories"] == [{"text": "Other"}, {"text": "★ 1,000"}]
        view = more(app, session)
        assert len(titles(view)) == 31 and titles(view)[-1] == "Forms"
        app.act(session, items(view)[-1]["actionIds"][0])
        assert last(app) == ("open", "https://djangopackages.org/grids/g/forms/")
        app.act(session, action(view, "Open Documentation", items(view)[0]))
        assert last(app) == ("open", "https://docs.example/x")
        app.act(session, action(view, "Open PyPI", items(view)[0]), error="no PyPI page")
        app.act(session, action(view, "Open Repository", items(view)[1]), error="no repository")
        app.act(session, action(view, "Copy Package URL", items(view)[0]))
        assert last(app) == ("write", "https://djangopackages.org/packages/p/rest-0/")
        view = app.act(session, dropdown(view)["actionId"], value="App")
        assert len(titles(view)) == 15
        view = app.act(session, dropdown(view)["actionId"], value="Framework")
        view = app.act(session, action(view, "Reset Search and Filters"))
        assert view["root"]["props"]["searchText"] == "" and dropdown(view)["value"] == "all"
        view = app.search(session, "rest")
        view = app.act(session, action(view, "View Details", items(view)[0]))
        text = markdown(view)
        assert "REST \\*0\\*" in text and "**Stars** 30,299" in text and "and 4 more" in text and "last year** 3" in text, text
        links = {(n["props"]["title"], n["props"]["target"]) for n in nodes(view["root"]) if n["type"] == "Detail.Metadata.Link"}
        assert ("Grid", "https://djangopackages.org/grids/g/rest/") in links and ("Category", "https://djangopackages.org/categories/apps/") in links
        assert not any(call[1] == "evil.example" for call in seen)
        app.act(session, action(view, "Open Repository"))
        assert last(app) == ("open", "https://github.com/a/b")


def test_django_packages_failure_then_recovery(data):
    routes = Flaky(django)
    with web(routes) as (origin, _), port("djangopackages", data, origin) as app:
        session, _ = app.open("search-packages")
        for answer in [(500, "x"), (429, "x"), (200, "<html>"), (200, {"detail": "x"})]:
            routes.answer = answer
            view = app.search(session, "rest")
            assert items(view, "List.EmptyView")[0]["title"] == "Django Packages did not answer"
        routes.answer = None
        view = app.act(session, action(view, "Refresh"))
        assert len(titles(view)) == 20 and len(dropdown(view)) and titles(view)[0] == "rest 0"
        routes.answer = (502, "x")
        view = app.act(session, action(view, "View Details", items(view)[0]))
        assert "HTTP 502" in markdown(view)
        routes.answer = None
        assert "For APIs" in markdown(app.act(session, action(view, "Refresh")))
        view = app.search(session, "nothing")
        assert items(view, "List.EmptyView")[0]["title"] == "No packages found"


# ---------------------------------------------------------------- Open Props

def open_props(method, host, path, query, headers, body):
    assert host == "unpkg.com", host
    if path == "/open-props@1/":
        return 200, {"package": "open-props", "version": "1.7.23"}
    name = path.removeprefix("/open-props@1.7.23/").removesuffix(".min.css")
    if name == "colors":
        hues = "".join(f"--{hue}-{n}:#{n:02x}{len(hue):02x}ff;" for hue in ["gray", "blue"] for n in range(13))
        return 200, f":where(html){{{hues}--not-a-color:1px}}"
    if name == "shadows":
        return 200, ":where(html){--shadow-1:0 1px hsl(var(--c)/1%);--shadow-2:0 2px}@media (dark){:where(html){--shadow-1:none}}"
    if name == "media":
        return 200, "@custom-media --OSdark  (prefers-color-scheme: dark);"
    return 200, f":where(html){{--{name.replace('.', '-')}-1:{name}}}"


def test_open_props_variables(data):
    with web(open_props) as (origin, seen), port("open-props", data, origin) as app:
        session, view = app.open("search-css-variables")
        sections = [n["props"]["title"] for n in nodes(view["root"]) if n["type"] == "List.Section"]
        assert len(sections) == 16 and sections[0] == "Animations" and sections[-1] == "Palette Colors", sections
        view = app.search(session, "shadow-1")
        assert titles(view) == ["--shadow-1"] and items(view)[0]["subtitle"] == "0 1px hsl(var(--c)/1%)"
        row = items(view)[0]
        for title, expected in [("Paste Variable", ("pasteText", "--shadow-1")), ("Paste as var()", ("pasteText", "var(--shadow-1)")),
                                ("Copy Variable", ("write", "--shadow-1")), ("Copy as var()", ("write", "var(--shadow-1)")),
                                ("Paste Value", ("pasteText", "0 1px hsl(var(--c)/1%)")), ("Copy Value", ("write", "0 1px hsl(var(--c)/1%)"))]:
            app.act(session, action(view, title, row))
            assert last(app) == expected, (title, last(app))
        assert row["actionIds"][0] == action(view, "Paste Variable", row)
        view = app.search(session, "osdark")
        assert items(view)[0]["subtitle"] == "(prefers-color-scheme: dark)"
        before = len(seen)
        app.refresh(session)
        assert len(seen) == before + 1  # Released files do not change; only the version is asked for.
        assert items(app.search(session, "нет 🙂"), "List.EmptyView")[0]["title"] == "Nothing found"


def test_open_props_colors(data):
    with web(open_props) as (origin, _), port("open-props", data, origin) as app:
        session, view = app.open("search-colors")
        assert view["root"]["type"] == "Grid" and view["root"]["props"]["columns"] == 7
        assert titles(view, "Grid.Section") == ["Gray", "Blue"] and len(items(view, "Grid.Item")) == 26
        view = app.search(session, "blue-3")
        tile = items(view, "Grid.Item")[0]
        assert (tile["title"], tile["content"]) == ("blue-3", {"color": "#0304ff"})
        app.act(session, action(view, "Copy as var()", tile))
        assert last(app) == ("write", "var(--blue-3)")
        assert titles(app.search(session, "#0c04ff"), "Grid.Item") == ["gray-12", "blue-12"]


def test_open_props_failure_then_recovery(data):
    routes = Flaky(open_props)
    for command, kind in [("search-css-variables", "List"), ("search-colors", "Grid")]:
        with web(routes) as (origin, _), port("open-props", data / kind, origin) as app:
            for answer in [(500, "x"), (404, "x"), (200, "<html>"), (200, "{}")]:
                routes.answer = answer
                session, view = app.open(command)
                assert items(view, f"{kind}.EmptyView")[0]["title"] == "Open Props did not load"
            routes.answer = None
            view = app.act(session, action(view, "Refresh"))
            assert items(view, f"{kind}.Item")
            routes.answer = (500, "x")
            view = app.refresh(session)
            assert len(items(view, f"{kind}.Item")) > 15  # The stored copy.
            routes.answer = None


if __name__ == "__main__":
    run(globals())
