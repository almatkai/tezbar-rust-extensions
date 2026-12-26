"""Protocol tests for the developer-tools-10 lane. Run through tools/verify.py.

Everything happens in temporary folders with a temporary home folder and a PATH that holds only the
fake npm and ping made here. All services are a local server with invented answers.
"""
import base64
from contextlib import contextmanager
import io
import json
import os
from pathlib import Path
import sys
import time
from urllib.parse import parse_qsl, unquote
import zipfile

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
WINDOWS = os.name == "nt"
OPEN, COPY, PASTE = "host.shell.open", "host.clipboard.write", "host.clipboard.pasteText"


class Site:
    """Canned answers by "METHOD host/path". An answer is text or JSON data, a finished
    (status, body), or a function of (query, body, headers) that returns one of these."""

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


@contextmanager
def drive(slug, data, site=None, effects=None, secrets=()):
    """A running extension. Afterwards no secret may be in a view, a host call or a file."""
    data = Path(data).resolve()
    home, programs = data / "home", data / "bin"
    for folder in (home, programs):
        folder.mkdir(parents=True, exist_ok=True)
    host = {name: True for name in (OPEN, COPY, PASTE, "host.shell.reveal", "host.settings.open")} | (effects or {})
    with web(site or Site({})) as (origin, _):
        port = Port(BINS, LANE, slug, data / "store", host)
        port.env = {name: os.environ[name] for name in ("SYSTEMROOT", "WINDIR", "TEMP", "TMP", "TMPDIR") if name in os.environ}
        port.env |= {"PATH": str(programs), "HOME": str(home), "USERPROFILE": str(home), "TEZBAR_PORT_FIXTURE_ORIGIN": origin}
        replies, inner = [], port.request

        def request(method, **params):
            replies.append(inner(method, **params))
            return replies[-1]
        port.request = request
        with port:
            yield port
    for secret in secrets:
        assert secret not in json.dumps([replies, port.calls], ensure_ascii=False), f"{secret} was shown"
        for file in (data / "store").rglob("*"):
            assert not file.is_file() or secret.encode() not in file.read_bytes(), f"{secret} is in {file.name}"


def item(view, title, kind="List.Item"):
    found = [props for props in items(view, kind) if props["title"] == title]
    assert found, f"No row {title!r} in {titles(view, kind)}"
    return found[0]


def press(port, session, view, title, row=None, *, error=None, kind="List.Item", **values):
    return port.act(session, action(view, title, row and item(view, row, kind)), error=error, **values)


def offers(view, row, kind="List.Item"):
    names = {a["id"]: a["title"] for a in view["actions"]}
    return [names[key] for key in item(view, row, kind)["actionIds"]]


def menu(view):
    """The menu beside the search field, where the app looks for it."""
    return view["root"]["props"]["searchBarAccessory"]


def options(view):
    return [n["props"]["value"] for n in nodes(menu(view)) if n["type"] == "List.Dropdown.Item"]


def choose(port, session, view, value):
    assert value in options(view), options(view)
    return port.act(session, menu(view)["props"]["actionId"], value=value)


def extras(view, row):
    return [extra["text"] for extra in item(view, row)["accessories"]]


def sections(view, kind="List.Section"):
    return titles(view, kind)


def says(view):
    """The text of an error page, in a list or a Detail."""
    props = view["root"]["props"]
    empty = [f"{p['title']} {p.get('description')}" for p in items(view, "List.EmptyView")]
    return " ".join([props.get("markdown") or "", *empty]).replace("\\", "")


def facts(root):
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(root) if n["type"].endswith("Metadata.Label")}


def links(root):
    return {n["props"]["text"]: n["props"]["target"] for n in nodes(root) if n["type"].endswith("Metadata.Link")}


def tags(root):
    return [n["props"]["text"] for n in nodes(root) if n["type"].endswith("TagList.Item")]


def row_node(view, title):
    return next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == title)


def last(port, method):
    return [params for name, params in port.calls if name == method][-1]


def copied(port):
    return last(port, COPY)["text"]


def opened(port):
    return last(port, OPEN)["target"]


def notice(reply):
    return " ".join(effect.get("title") or "" for effect in reply.get("effects") or [])


TROUBLES = [((500, "<h1>oops</h1>"), "has problems"), ((429, {}), "limits how often"), ((404, "x"), "does not have this"),
            ((200, "<h1>login</h1>"), "cannot read"), ((200, "[5]"), "cannot read")]


def recovers(port, site, command, troubles=TROUBLES, **more):
    """Opens a command while its service is broken in several ways, then when it works again."""
    site.down = troubles[0][0]
    session, view = port.open(command, **more)
    for down, words in troubles:
        site.down = down
        view = press(port, session, view, "Refresh")
        assert words in says(view) and not items(view), (words, says(view), items(view))
        assert "<h1>" not in json.dumps(view)
    site.down = None
    return session, press(port, session, view, "Refresh")


def fake(path, code):
    """A real program that notes its arguments and then runs `code` with `args`, `store` and `say`."""
    log, store = path.with_suffix(".log"), path.with_suffix(".json")
    log.mkdir(parents=True, exist_ok=True)
    code = f"""import json, os, sys, time
args, store = sys.argv[1:], {str(store)!r}
with open(os.path.join({str(log)!r}, f"{{time.time_ns():020d}}-{{os.getpid()}}"), "w", encoding="utf-8") as file:
    json.dump(dict(args=args, folder=os.getcwd()), file)
def say(text, to="stdout"):
    getattr(sys, to).buffer.write(text.encode())
    getattr(sys, to).buffer.flush()
{code}"""
    if not WINDOWS:
        path.write_text(f"#!{sys.executable} -IB\n{code}", encoding="utf-8")
        path.chmod(0o755)
        return path
    from pip._vendor import distlib
    archive = io.BytesIO()
    with zipfile.ZipFile(archive, "w") as bundle:
        bundle.writestr("__main__.py", code)
    # The windowless kind: no console flashes up, and pipes still work.
    stub = Path(distlib.__file__).with_name("w64.exe").read_bytes()
    python = Path(sys.executable).with_name("pythonw.exe")
    path.with_name(path.name + ".exe").write_bytes(stub + f'#!"{python}"\r\n'.encode() + archive.getvalue())
    return path


def runs(path):
    return [json.loads(f.read_text(encoding="utf-8")) for f in sorted(path.with_suffix(".log").iterdir())]


# --- pulsemcp ---------------------------------------------------------------------------------

def server(name, visitors, transport, **more):
    return {"server": {"name": name, "title": more.get("title", name), "description": "Does *things*", "version": "1.2.0", "$schema": "https://e.org/s.json",
                       "repository": {"url": more.get("source", "")}, "websiteUrl": more.get("site", ""),
                       **({"remotes": [{"type": transport, "url": "https://mcp.example.org/sse"}]} if transport != "stdio" else
                          {"packages": [{"registry_name": "npm", "name": "@acme/files", "version": "3.1.0", "transport": {"type": "stdio"}}]})},
            "_meta": {"com.pulsemcp/server": {"visitorsEstimateTotal": visitors, "isOfficial": visitors > 1000},
                      "com.pulsemcp/server-version": {"publishedAt": "2020-03-01T10:00:00Z", "updatedAt": "2020-04-02T10:00:00Z"}}}


PULSE = "GET api.pulsemcp.com/v0.1/servers"
KEYS = {"preferences": {"apiKey": "pulse-key-77", "tenantId": "tenant-5"}}


def pulse():
    found = [server("io.b/files", 90, "stdio", title="Аfiles 🚀"), server("io.a/web", 12345, "sse", title="Web", source="https://github.com/acme/web", site="https://web.example.org/")]
    return Site({PULSE: lambda query, *_: {"servers": found if query["search"] != "none" else []}})


def test_pulsemcp_needs_a_key(data):
    site = pulse()
    with drive("pulsemcp", data, site) as port:
        session, view = port.open("search-servers")
        assert "PulseMCP Key Missing" in says(view) and not site.calls
        press(port, session, view, "Open Settings")
        assert last(port, "host.settings.open") == {"section": "extensions"}
        press(port, session, view, "About PulseMCP Keys")
        assert opened(port) == "https://www.pulsemcp.com/api"


def test_pulsemcp_searches_sorts_and_filters(data):
    site = pulse()
    with drive("pulsemcp", data, site, secrets=["pulse-key-77"]) as port:
        session, view = port.open("search-servers", **KEYS)
        assert titles(view) == ["Web", "Аfiles 🚀"], titles(view)
        assert extras(view, "Web") == ["Official", "Updated > 6 months ago", "12K visitors"]
        _, query, _, headers = site.calls[0]
        assert query == {"search": "", "limit": "50", "version": "latest"}
        assert (headers["x-api-key"], headers["x-tenant-id"]) == ("pulse-key-77", "tenant-5")
        view = choose(port, session, view, "sort:name")
        assert titles(view) == ["Web", "Аfiles 🚀"], "io.a comes before io.b"
        view = choose(port, session, view, "transport:stdio")
        assert titles(view) == ["Аfiles 🚀"]
        press(port, session, view, "Copy Server Name", "Аfiles 🚀")
        assert copied(port) == "io.b/files"
        page = press(port, session, view, "View Details", "Аfiles 🚀")
        assert "@acme/files" in page["root"]["props"]["markdown"] and facts(page["root"])["Author"] == "io.b"
        view = port.act(session, page["root"]["props"]["backActionId"])
        assert titles(view) == ["Аfiles 🚀"]
        view = port.search(session, "none")
        assert "No Servers Found" in says(view) and site.calls[-1][1]["search"] == "none"
        session, view = port.open("search-servers", **KEYS)
        assert titles(view) == ["Аfiles 🚀"] and menu(view)["props"]["value"] == "transport:stdio", "the last choice is remembered"
        view = choose(port, session, view, "transport:http")
        page = press(port, session, view, "View Details", "Web")
        assert links(page["root"])["acme"] == "https://github.com/acme" and facts(page["root"])["Published"] == "01.03.2020"
        assert "Official" in tags(page["root"])


def test_pulsemcp_recovers(data):
    site = pulse()
    with drive("pulsemcp", data, site, secrets=["pulse-key-77"]) as port:
        troubles = [*TROUBLES, ((401, {}), "did not accept the API key"), ((403, {}), "does not belong to this tenant")]
        _, view = recovers(port, site, "search-servers", troubles, **KEYS)
        assert len(titles(view)) == 2


# --- jsr --------------------------------------------------------------------------------------

def jsr_page(key="k1"):
    boot = json.dumps(json.dumps([[1], {"appId": 2, "apiKey": 3, "indexName": 4}, "APP1", key, "prod_packages"]))
    return f"<html><script>boot({{A}},{boot});</script></html>"


def jsr_package(scope, name, **more):
    return {"scope": scope, "name": name, "description": f"About {name}", "score": 94, "runtimeCompat": {"node": True, "deno": True, "bun": False}, **more}


def jsr():
    one, path = "GET api.jsr.io/scopes/std/packages", jsr_package("std", "path", latestVersion="1.1.0", versionCount=2, dependencyCount=1, dependentCount=1500, readmeSource="readme",
                                                                 createdAt="2020-01-01T00:00:00Z", githubRepository={"owner": "acme", "name": "std"})
    hits = {"hits": [{"objectID": "@std/path", **jsr_package("std", "path")}, {"objectID": "@x/bad", "scope": "x/y", "name": "bad"}]}
    site = Site({
        "GET jsr.io/": lambda *_: jsr_page(site.key), "POST app1-dsn.algolia.net/1/indexes/prod_packages/query": lambda _, body, headers: hits if headers["x-algolia-api-key"] == site.key else (403, {}),
        "GET api.jsr.io/stats": {"featured": [{"scope": "std", "name": "path"}], "newest": [{"scope": "новый", "name": "x"}, {"scope": "me", "name": "fresh"}]},
        one: {"items": [path], "total": 41}, f"{one}/path": path,
        f"{one}/path/versions": {"items": [{"version": "1.1.0", "createdAt": "2020-02-01T00:00:00Z", "updatedAt": "2020-02-01T00:00:00Z", "readmePath": "/README.md"}, {"version": "1.0.0", "updatedAt": "2020-01-01T00:00:00Z", "yanked": True}]},
        f"{one}/path/downloads": {"total": [{"count": 1000}, {"count": 234}], "recentVersions": [{"version": "1.1.0", "downloads": [{"count": 7}, {"count": 5}]}]},
        f"{one}/path/dependents": {"items": [{"scope": "me", "package": "app"}], "total": 1500},
        f"{one}/path/versions/1.1.0/dependencies": [{"kind": "npm", "name": "left-pad", "path": ""}, {"kind": "npm", "name": "left-pad", "path": ""}],
        "GET jsr.io/@std/path/1.1.0_meta.json": {"manifest": {"/a.ts": {"size": 2048}, "/b.ts": {"size": 1024}}, "exports": {".": "./a.ts"}},
        "GET jsr.io/@std/path/1.1.0/README.md": "# Пути 🚀\n\nHello",
    })
    site.key = "k1"
    return site


def test_jsr_shows_featured_and_searches(data):
    site = jsr()
    with drive("jsr", data, site) as port:
        session, view = port.open("search-jsr")
        assert sections(view) == ["Featured", "Newest"] and titles(view) == ["@std/path", "@me/fresh"], titles(view)
        assert extras(view, "@std/path") == ["Node · Deno", "94%"]
        view = port.search(session, "path scope:std runtime:browsers")
        _, _, body, headers = site.sent("algolia")[-1]
        assert body == {"query": "path", "filters": 'scope:"std" AND runtimeCompat.browser:true', "hitsPerPage": 50} and headers["x-algolia-application-id"] == "APP1"
        assert titles(view) == ["@std/path"]
        press(port, session, view, "Copy Install Command for pnpm", "@std/path")
        assert copied(port) == "pnpm dlx jsr add @std/path"
        assert "Copy Install Command for Bun" not in offers(view, "@std/path")
        press(port, session, view, "Open Search on JSR", "@std/path")
        assert opened(port) == "https://jsr.io/packages?search=path%20scope%3Astd%20runtime%3Abrowser", opened(port)
        stats = len(site.sent("/stats"))
        assert len(titles(port.search(session, ""))) == 2 and len(site.sent("/stats")) == stats, "the front page is not asked for again"
        # JSR changes its key: the extension reads the new one and tries once more.
        site.key = "k2"
        assert titles(port.search(session, "@std/")) == ["@std/path"] and site.sent("algolia")[-1][2]["filters"] == 'scope:"std"'


def test_jsr_details_readme_and_versions(data):
    site = jsr()
    with drive("jsr", data, site) as port:
        session, view = port.open("search-jsr", preferences={"openWebsiteByDefault": True})
        assert offers(view, "@std/path")[:2] == ["Open on JSR", "Show Details"]
        press(port, session, view, "Open on JSR", "@std/path")
        assert opened(port) == "https://jsr.io/@std/path"
        page = press(port, session, view, "Show Details", "@std/path")
        known = facts(page["root"])
        assert (known["Version"], known["Downloads (90 Days)"], known["Size"], known["Entry Points"]) == ("1.1.0 (2 total)", "1,234", "3.0 KB (2 files)", "1"), known
        markdown = page["root"]["props"]["markdown"]
        assert markdown.count("npmjs.com/package/left-pad") == 1 and "[1499 more](<https://jsr.io/@std/path/dependents>)" in markdown, markdown
        scope = press(port, session, page, "Show All 41 Packages of @std")
        assert titles(scope) == ["@std/path"] and site.sent("algolia")[-1][2]["filters"] == 'scope:"std"'
        page = port.act(session, scope["root"]["props"]["backActionId"])
        readme = press(port, session, page, "Show Readme")
        assert readme["root"]["props"]["markdown"] == "# Пути 🚀\n\nHello"
        page = port.act(session, readme["root"]["props"]["backActionId"])
        versions = press(port, session, page, "Show Versions")
        assert titles(versions) == ["1.1.0", "1.0.0"] and extras(versions, "1.1.0")[0] == "12 downloads" and extras(versions, "1.0.0")[0] == "Yanked"
        press(port, session, versions, "Copy Import from esm.sh", "1.1.0")
        assert copied(port) == 'import {  } from "https://esm.sh/jsr/@std/path@1.1.0"'


def test_jsr_recovers(data):
    site = jsr()
    with drive("jsr", data, site) as port:
        session, view = recovers(port, site, "search-jsr")
        assert len(titles(view)) == 2
        site.table["GET jsr.io/"] = "<html></html>"
        view = port.search(session, "path")
        assert "Search Not Available" in says(view) and view["root"]["props"]["__hasServerSearch"]
        site.table["GET jsr.io/"] = jsr_page()
        assert titles(press(port, session, view, "Refresh")) == ["@std/path"]


# --- nuget ------------------------------------------------------------------------------------

def nuget():
    found = {"id": "Acme.Json", "version": "13.0.3", "title": "Acme JSON", "description": "Fast <b>JSON</b>", "authors": ["Ада", "Bo"], "tags": ["json"], "totalDownloads": 5_600_000,
             "projectUrl": "https://acme.example.org/", "iconUrl": "javascript:1", "versions": [{"version": "12.0.0"}, {"version": "13.0.3"}]}
    return Site({"GET azuresearch-usnc.nuget.org/query": lambda query, *_: {"data": [found, {"id": "a; rm", "version": "1"}] if query["q"] != "none" else []}})


def test_nuget_searches_and_copies(data):
    site = nuget()
    with drive("nuget", data, site) as port:
        session, view = port.open("index")
        assert titles(view) == ["Acme JSON"] and extras(view, "Acme JSON") == ["⇩ 5.6M", "13.0.3"]
        view = press(port, session, view, "Copy Install Command", "Acme JSON")
        assert copied(port) == "dotnet add package Acme.Json --version 13.0.3" and notice(view) == "Install command copied"
        page = press(port, session, view, "Show Details", "Acme JSON")
        assert facts(page["root"])["Authors"] == "Ада, Bo" and links(page["root"])["12.0.0"] == "https://www.nuget.org/packages/Acme.Json/12.0.0"
        assert "<b>" not in page["root"]["props"]["markdown"]
        press(port, session, page, "Paste Install Command")
        assert last(port, PASTE)["text"] == "dotnet add package Acme.Json --version 13.0.3"
        port.act(session, page["root"]["props"]["backActionId"])
        assert "No Packages Found" in says(port.search(session, "none")) and site.calls[-1][1] == {"q": "none", "prerelease": "false", "semVerLevel": "2.0.0"}
        for style, line in [("package-manager", "Install-Package Acme.Json -Version 13.0.3"), ("package-reference", '<PackageReference Include="Acme.Json" Version="13.0.3" />'), ("packet-cli", "paket add Acme.Json --version 13.0.3")]:
            session, view = port.open("index", preferences={"command-to-copy": style, "nuget-channel": "preview"})
            press(port, session, view, "Paste Install Command", "Acme JSON")
            assert last(port, PASTE)["text"] == line and site.calls[-1][1]["prerelease"] == "true"


def test_nuget_recovers(data):
    site = nuget()
    with drive("nuget", data, site) as port:
        assert titles(recovers(port, site, "index")[1]) == ["Acme JSON"]


# --- agent-ecosystem-map ----------------------------------------------------------------------

def write(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


def test_ecosystem_is_listed(data):
    home, work = data / "home", data / "Проект"
    write(home / ".claude/commands/git/commit.md", "---\nname: Коммит 🚀\ndescription: Writes *commits*\n---\nbody")
    write(home / ".claude/agents/reviewer.md", "# Reviewer\n\nReads code")
    write(home / ".claude/mcp.json", json.dumps({"mcpServers": {"files": {"command": "npx", "args": ["--key", "secret-arg"], "env": {"K": "secret-env"}}}}))
    write(work / ".cursor/rules/style.md", "Tabs only")
    write(work / ".mcp.json", json.dumps({"mcpServers": {"files": {}}}))
    write(work / "AGENTS.md", "Be kind")
    with drive("agent-ecosystem-map", data, secrets=["secret-arg", "secret-env"]) as port:
        given = {"preferences": {"projectPath": str(work)}}
        session, view = port.open("search-ecosystem", **given)
        assert sections(view) == ["Skills", "Agents", "MCP Servers", "Rules", "Instructions"], sections(view)
        assert titles(view) == ["Коммит 🚀", "reviewer", "files", "style", "AGENTS.md"] and extras(view, "files") == ["Claude +1"]
        assert facts(row_node(view, "files"))["Command"] == "npx" and view["root"]["props"]["isShowingDetail"]
        view = port.search(session, "КОММИТ")
        assert titles(view) == ["Коммит 🚀"]
        file = str((home / ".claude/commands/git/commit.md").resolve())
        press(port, session, view, "Open File", "Коммит 🚀")
        press(port, session, view, "Copy Path", "Коммит 🚀")
        press(port, session, view, "Show in Folder" if WINDOWS else "Show in Finder", "Коммит 🚀")
        assert opened(port) == copied(port) == last(port, "host.shell.reveal")["path"] and Path(copied(port)) == Path(file)
        (home / ".claude/commands/git/commit.md").unlink()
        before = len(port.calls)
        press(port, session, view, "Open File", "Коммит 🚀", error="File Not Found")
        assert len(port.calls) == before
        view = port.search(session, "")
        assert "Коммит 🚀" not in titles(press(port, session, view, "Refresh", "reviewer"))
        assert titles(port.open("agents", **given)[1]) == ["reviewer"]
        assert titles(port.open("rules", **given)[1]) == ["style"]


def test_ecosystem_can_be_empty(data):
    with drive("agent-ecosystem-map", data) as port:
        session, view = port.open("search-ecosystem")
        assert "Nothing Found" in says(view)
        write(data / "home/.gemini/GEMINI.md", "Hello")
        assert titles(press(port, session, view, "Refresh")) == ["gemini-gemini"]
        session, view = port.open("rules", preferences={"projectPath": str(data / "none")})
        assert "Project Folder Not Found" in says(view) and action(view, "Open Settings")


# --- raycast-nrm ------------------------------------------------------------------------------

def fake_npm(data):
    """Keeps the registry in a file of the test. `stuck` stands for a setting that overrules it."""
    npm = data / "bin" / "npm"
    npm.parent.mkdir(parents=True, exist_ok=True)
    npm.with_suffix(".json").write_text(json.dumps({"registry": "https://registry.npmjs.org/"}), encoding="utf-8")
    return fake(npm, """
with open(store, encoding="utf-8") as file:
    known = json.load(file)
if known.get("broken"):
    say("npm error code EPERM", "stderr")
    sys.exit(1)
if args == ["config", "get", "registry"]:
    say("npm notice hello\\n", "stderr")
    say(known["registry"] + "\\n")
elif args[:2] == ["config", "set"] and args[2].startswith("registry=") and len(args) == 3:
    if not known.get("stuck"):
        known["registry"] = args[2].removeprefix("registry=")
        with open(store, "w", encoding="utf-8") as file:
            json.dump(known, file)
else:
    sys.exit(9)""")


def used(view):
    return [props["title"] for props in items(view) if any(extra["text"] == "In use" for extra in props["accessories"])]


def test_nrm_switches_the_registry(data):
    npm = fake_npm(data)
    with drive("raycast-nrm", data) as port:
        session, view = port.open("main")
        assert titles(view) == ["npm", "yarn", "cnpm", "taobao", "npmMirror"] and used(view) == ["npm"]
        view = press(port, session, view, "Select taobao", "taobao")
        assert notice(view) == "npm now uses taobao" and used(view) == ["taobao"]
        assert json.loads(npm.with_suffix(".json").read_text())["registry"] == "https://registry.npmmirror.com/"
        assert runs(npm)[1]["args"] == ["config", "set", "registry=https://registry.npmmirror.com/"]
        assert all(Path(run["folder"]).resolve() == (data / "home").resolve() for run in runs(npm))
        press(port, session, view, "Copy Registry URL", "yarn")
        assert copied(port) == "https://registry.yarnpkg.com/"
        npm.with_suffix(".json").write_text(json.dumps({"registry": "https://npm.example.org", "stuck": True}))
        view = press(port, session, view, "Refresh", "npm")
        assert titles(view)[0] == "Current registry" and used(view) == ["Current registry"]
        view = press(port, session, view, "Select yarn", "yarn", error="still uses https://npm.example.org")
        assert used(view) == ["Current registry"]


def test_nrm_without_npm_or_with_a_broken_one(data):
    with drive("raycast-nrm", data) as port:
        session, view = port.open("main")
        assert "npm Not Found" in says(view)
        press(port, session, view, "Get Node.js")
        assert opened(port) == "https://nodejs.org/en/download"
        npm = fake_npm(data)
        npm.with_suffix(".json").write_text('{"broken": true}')
        view = press(port, session, view, "Refresh")
        assert "npm error code EPERM" in says(view)
        npm.with_suffix(".json").write_text('{"registry": "https://r.cnpmjs.org"}')
        assert used(press(port, session, view, "Refresh")) == ["cnpm"]


def test_nrm_reads_a_gist(data):
    fake_npm(data)
    own = [{"id": "w", "title": "Работа 🏢", "subtitle": "intern", "registry": "https://npm.example.org"}, {"title": "bad", "registry": "file:///srv/x"}]
    site = Site({"GET api.github.com/gists/abc123": {"files": {"mine.json": {"content": json.dumps(own)}}}})
    given = {"preferences": {"access-token": "ghp-secret-9", "gist-id": "abc123", "filename": "mine.json"}}
    with drive("raycast-nrm", data, site, secrets=["ghp-secret-9"]) as port:
        session, view = port.open("main", **given)
        assert titles(view) == ["Current registry", "Работа 🏢"] and site.calls[0][3]["authorization"] == "Bearer ghp-secret-9"
        for down, words in [((500, "<h1>"), "has problems"), ((401, {}), "did not accept"), ((302, "", {"Location": "https://e.org/"}), "HTTP 302"), ((200, {"files": {}}), "no file called mine.json")]:
            site.down = down
            view = press(port, session, view, "Refresh", titles(view)[0])
            assert titles(view)[0] == "Your own list could not be loaded" and words in items(view)[0]["subtitle"] and used(view) == ["npm"], items(view)[0]
        assert not site.sent("e.org")
        site.down = None
        view = press(port, session, view, "Refresh", titles(view)[0])
        view = press(port, session, view, "Select Работа 🏢", "Работа 🏢")
        assert used(view) == ["Работа 🏢"]


# --- helm-chart -------------------------------------------------------------------------------

def test_helm_chart_searches_opens_and_recovers(data):
    chart = {"name": "nginx", "normalized_name": "nginx", "description": "Веб-сервер", "logo_image_id": "a-1", "repository": {"name": "bitnami", "organization_name": "acme"}}
    site = Site({"GET artifacthub.io/api/v1/packages/search": lambda query, *_: {"packages": [chart, {"name": "x"}] if query["ts_query_web"] != "none" else []}})
    with drive("helm-chart", data, site) as port:
        session, view = recovers(port, site, "index")
        assert titles(view) == ["nginx", "Show More on Artifact Hub"] and extras(view, "nginx") == ["acme"] and item(view, "nginx")["icon"] == "https://artifacthub.io/image/a-1@1x"
        view = port.search(session, "веб nginx")
        assert (site.calls[-1][1]["ts_query_web"], site.calls[-1][1]["kind"]) == ("веб nginx", "0")
        press(port, session, view, "Open in Browser", "nginx")
        assert opened(port) == "https://artifacthub.io/packages/helm/bitnami/nginx"
        press(port, session, view, "Copy URL", "nginx")
        assert copied(port) == "https://artifacthub.io/packages/helm/bitnami/nginx"
        assert "No Charts Found" in says(port.search(session, "none"))


# --- daisyui ----------------------------------------------------------------------------------

DAISY = "GET raw.githubusercontent.com/saadeghi/daisyui/master/packages/docs/src"


def daisy():
    menu = "sidebar:\n  components:\n    - name: Components\n      items:\n        - name: Actions\n          icon: '<svg/>'\n        - name: Button\n          href: /components/button/\n        - name: Layout\n        - name: Join\n          href: /components/join/\n"
    page = "---\ntitle: Button\n---\n```html\n<button class=\"$$btn\" onclick=\"go()\">Да 🚀</button>\n```\n"
    return Site({
        "GET cdn.jsdelivr.net/npm/daisyui@5/theme/light.css": "--color-base-100: oklch(100% 0 0);\n--color-primary: oklch(45% 0.24 277.023);\n--color-primary-content: oklch(93% 0.034 272.788);",
        "GET cdn.jsdelivr.net/npm/daisyui@5/theme/dark.css": "--color-base-100: oklch(25.33% 0.016 252.42);\n--color-primary: oklch(58% 0.233 277.117);",
        f"{DAISY}/lib/data/navigation.yaml": menu, f"{DAISY}/routes/(routes)/components/button/+page.md": page, f"{DAISY}/routes/(routes)/components/join/+page.md": "none",
        "GET daisyui.com/llms.txt": "# d\n### Button\nUse buttons to act.\n\n[Button](https://daisyui.com/components/button/)\n",
    })


def test_daisyui_colors(data):
    site = daisy()
    with drive("daisyui", data, site) as port:
        session, view = recovers(port, site, "daisyui-colors")
        assert sections(view) == ["Primary", "Base"] and titles(view) == ["primary", "primary-content", "base-100"]
        shown = tags(row_node(view, "base-100"))
        assert shown == ["#ffffff", "oklch(100% 0 0)", "#1d232a", "oklch(25.33% 0.016 252.42)"], shown
        for title, text in [("Copy Color Name", "base-100"), ("Copy Dark Hex", "#1d232a"), ("Copy Light OKLCH", "oklch(100% 0 0)"), ("Copy CSS Variable", "--color-base-100")]:
            press(port, session, view, title, "base-100")
            assert copied(port) == text
        assert "Copy Dark Hex" not in offers(view, "primary-content"), "the dark theme lacks it"
        assert titles(choose(port, session, view, "Base")) == ["base-100"]
        session, view = port.open("daisyui-colors")
        assert titles(view) == ["base-100"], "the section is remembered"
        assert len(titles(choose(port, session, view, "all"))) == 3


def test_daisyui_components(data):
    site = daisy()
    with drive("daisyui", data, site) as port:
        session, view = recovers(port, site, "daisyui-components", TROUBLES[:4])
        assert sections(view, "Grid.Section") == ["Actions", "Layout"] and titles(view, "Grid.Item") == ["Button", "Join"]
        button = item(view, "Button", "Grid.Item")
        assert (button["subtitle"], button["content"]) == ("Use buttons to act.", "https://img.daisyui.com/images/components/button.webp")
        press(port, session, view, "Open Documentation", "Button", kind="Grid.Item")
        assert opened(port) == "https://daisyui.com/components/button/"
        page = press(port, session, view, "View Details", "Button", kind="Grid.Item")
        press(port, session, page, "Copy HTML")
        assert copied(port) == '<button class="btn" onclick="go()">Да 🚀</button>'
        press(port, session, page, "Copy JSX")
        assert copied(port) == '<button className="btn" onClick={() => { go() }}>Да 🚀</button>'
        view = port.act(session, page["root"]["props"]["backActionId"])
        page = press(port, session, view, "View Details", "Join", kind="Grid.Item")
        assert "has no example" in says(page) and "Copy HTML" not in [a["title"] for a in page["actions"]]
        view = port.act(session, page["root"]["props"]["backActionId"])
        assert titles(choose(port, session, view, "Layout"), "Grid.Item") == ["Join"]
        del site.table["GET daisyui.com/llms.txt"]
        assert titles(port.open("daisyui-components")[1], "Grid.Item") == ["Join"], "works without the descriptions"


# --- geoping ----------------------------------------------------------------------------------

def test_geoping_compares_regions(data):
    ping = data / "bin" / "ping"
    ping.parent.mkdir(parents=True, exist_ok=True)
    fake(ping, """
address, times = args[-1], {"192.0.2.1": 240, "192.0.2.2": 12}
if address not in times:
    say("Destination host unreachable")
    sys.exit(1)
if os.name == "nt":
    say(f"Antwort von {address}: Bytes=32 Zeit={times[address]}ms TTL=53\\r\\n\\r\\nPing-Statistik\\r\\n Minimum = 1ms\\r\\n")
else:
    say(f"PING {address}\\n64 bytes from {address}: icmp_seq=0 ttl=53 time={times[address]}.2 ms\\n\\n1 packets transmitted\\n")""")
    node = lambda ip: [{"IPv4": ip}]
    site = Site({"GET controlplane.tailscale.com/derpmap/default": {"Regions": {
        "1": {"RegionCode": "nyc", "RegionName": "New York", "Nodes": node("192.0.2.1")}, "2": {"RegionCode": "ala", "RegionName": "Алматы", "Nodes": node("192.0.2.2")},
        "3": {"RegionCode": "off", "RegionName": "Offline", "Nodes": node("192.0.2.3")}, "4": {"RegionCode": "odd", "RegionName": "Odd", "Nodes": node("-f")}}}})
    with drive("geoping", data, site) as port:
        session, view = recovers(port, site, "ping")
        assert titles(view) == ["Алматы", "New York", "Offline"] and [extras(view, title) for title in titles(view)] == [["12ms"], ["240ms"], ["Unreachable"]]
        assert offers(view, "Алматы")[0] == "Refresh"
        press(port, session, view, "Copy Result", "Алматы")
        press(port, session, view, "Paste Result", "Offline")
        assert copied(port) == "Server: Алматы (ALA) - Latency: 12ms" and last(port, PASTE)["text"] == "Server: Offline (OFF) - Latency: Unreachable"
        wanted = ["-n", "1", "-w", "3000"] if WINDOWS else ["-c", "1", "-W", "3000"]
        assert sorted(run["args"] for run in runs(ping)) == [[*wanted, f"192.0.2.{n}"] for n in (1, 2, 3)], runs(ping)
        assert offers(port.open("ping", preferences={"primaryAction": "paste"})[1], "Алматы") == ["Paste Result", "Refresh", "Copy Result"]


# --- shadcn-svelte and shadcn-vue -------------------------------------------------------------

def shadcn(slug, data, host, registry, page):
    entry = lambda name, kind: {"name": name, "type": f"registry:{kind}"}
    site = Site({f"GET {host}/{registry}": [entry("alert-dialog", "ui"), entry("login-01", "block"), entry("alert-dialog", "ui"), entry("a&b", "ui"), 5]})
    with drive(slug, data, site) as port:
        session, view = port.open("search-documentation")
        assert sections(view) == ["Getting Started", "Installation", "Dark Mode"] and not site.calls
        press(port, session, view, "Open in Browser", page)
        assert opened(port).startswith(f"https://{host}/docs/installation/")
        press(port, session, view, "Copy URL", "Theming")
        assert copied(port) == f"https://{host}/docs/theming"
        session, view = recovers(port, site, "search-components", TROUBLES[:4])
        assert titles(view) == ["Alert Dialog"]
        press(port, session, view, "Open in Browser", "Alert Dialog")
        assert opened(port) == f"https://{host}/docs/components/alert-dialog"
        for tool, start in [("npm", "npx"), ("Yarn", "yarn dlx"), ("pnpm", "pnpm dlx"), ("Bun", "bunx --bun")]:
            press(port, session, view, f"Copy Add Command [{tool}]", "Alert Dialog")
            assert copied(port) == f"{start} {slug}@latest add alert-dialog"


def test_shadcn_svelte(data):
    shadcn("shadcn-svelte", data, "www.shadcn-svelte.com", "registry/index.json", "SvelteKit")


def test_shadcn_vue(data):
    shadcn("shadcn-vue", data, "www.shadcn-vue.com", "r/index.json", "Laravel")


# --- hephaestus -------------------------------------------------------------------------------

DOCUMENT = '{"user": {"first_name": "Аня", "age": 3}, "tags": ["a"], "nick": null}'


def generate(port, session, view, button="Generate", **values):
    result = press(port, session, view, button, **values)
    assert result["root"]["type"] == "Detail", result
    press(port, session, result, "Copy")
    return copied(port), port.act(session, result["root"]["props"]["backActionId"])


def test_hephaestus_makes_types(data):
    with drive("hephaestus", data) as port:
        session, view = port.open("json2Swift")
        assert [p["id"] for kind in ("Form.TextArea", "Form.Dropdown", "Form.TextField") for p in items(view, kind)] == ["jsonValue", "option", "name"]
        text, view = generate(port, session, view, jsonValue=DOCUMENT, option="Class", name="")
        assert text.startswith("class User {\n    let user: UserUser\n") and "let firstName: String" in text and "let nick: Any?" in text, text
        assert next(p for p in items(port.open("json2Swift")[1], "Form.Dropdown"))["defaultValue"] == "Class", "the type is remembered"
        session, view = port.open("json2ObjectiveC")
        text, _ = generate(port, session, view, jsonValue=DOCUMENT, prefix="AB", name="root")
        assert "@interface ABRoot : NSObject" in text and "@property (nonatomic, strong) ABUser *user;" in text, text
        session, view = port.open("json2Typescript")
        text, _ = generate(port, session, view, jsonValue=DOCUMENT, name="My model")
        assert text.startswith("export interface MyModel {\n    user: User;\n    tags: string[];\n    nick: null;\n}"), text


def test_hephaestus_formats(data):
    with drive("hephaestus", data) as port:
        session, view = port.open("jsonFormat")
        view = press(port, session, view, "Format", jsonValue="  ", error="Enter the JSON first")
        assert items(view, "Form.TextArea")[0]["error"] == "Enter the JSON first"
        view = press(port, session, view, "Format", jsonValue='{"a": process.exit()}', error="Invalid JSON")
        assert "line 1" in items(view, "Form.TextArea")[0]["error"]
        for source in ['{"a":1.0,"б":[1,2]}', json.dumps('{"a":1.0,"б":[1,2]}'), "{a: 1.0, 'б': [1, 2,]};"]:
            text, view = generate(port, session, view, "Format", jsonValue=source)
            assert text in ('{\n\t"a": 1.0,\n\t"б": [1, 2]\n}', '{\n\t"a": 1,\n\t"б": [1, 2]\n}'), text
        assert "error" not in items(view, "Form.TextArea")[0], "an old mistake is forgotten"
        press(port, session, view, "Format", jsonValue="x" * 600_000, error="too long")


# --- design-skills ----------------------------------------------------------------------------

def designs():
    script = 'a=[{slug:"acme/DESIGN",name:"Acme",description:"Warm \\"дом\\" 🏠",owner:"acme",category:"ai-ml",x:1},{slug:"b.app/DESIGN",name:"Beta",description:"",owner:"b",category:"fintech"}]'
    return Site({
        "GET getdesign.md/": '<script src="/assets/main-Ab1.js"></script>', "GET getdesign.md/assets/main-Ab1.js": script,
        "GET getdesign.md/sitemap.xml": "<loc>https://getdesign.md/linear.app/design-md</loc>", "GET getdesign.md/design-md/acme/DESIGN.md": "# Acme\n\nТепло",
        "GET getdesign.md/api/cli/downloads": lambda query, *_: {"ok": True, "downloadCount": {"acme": 21283, "b.app": 7}[query["brand"]]},
    })


def with_counts(port, session, wanted):
    """The counts come in later; the app is told and asks for the view again."""
    end = time.time() + 20
    while time.time() < end:
        view = port.refresh(session)
        if view.get("root") and wanted in json.dumps(view):
            return view
        time.sleep(0.05)
    raise AssertionError("no counts")


def test_design_skills_are_browsed(data):
    site = designs()
    with drive("design-skills", data, site) as port:
        session, view = recovers(port, site, "search-design-skills", TROUBLES[:3])
        assert titles(view) == ["Acme", "Beta"] and options(view) == ["all", "ai-ml", "fintech"]
        view = with_counts(port, session, "21K installs")
        assert extras(view, "Beta") == ["7 installs"] and any("invalidate" in json.dumps(event) for event in port.events)
        press(port, session, view, "Copy Install Command", "Acme")
        assert copied(port) == "npx getdesign@latest add acme"
        assert notice(press(port, session, view, "Copy DESIGN.md Content", "Acme")) == "DESIGN.md copied" and copied(port) == "# Acme\n\nТепло"
        view = port.search(session, "")
        press(port, session, view, "Copy DESIGN.md Content", "Beta", error="Not Found")
        view = port.search(session, "")
        view = press(port, session, view, "Add to Favorites", "Beta")
        assert sections(view) == ["Favorites", "All Design Skills"] and titles(view) == ["Beta", "Acme"]
        page = press(port, session, view, "View DESIGN.md", "Acme")
        assert page["root"]["props"]["markdown"] == "# Acme\n\nТепло" and facts(page["root"])["Description"] == 'Warm "дом" 🏠'
        press(port, session, page, "Open on getdesign.md")
        assert opened(port) == "https://getdesign.md/acme/design-md"
        view = port.act(session, page["root"]["props"]["backActionId"])
        assert titles(choose(port, session, view, "fintech")) == ["Beta"]
        asked = len(site.sent("downloads"))
        session, view = port.open("search-design-skills")
        assert titles(view) == ["Beta"] and extras(view, "Beta") == ["7 installs"] and len(site.sent("downloads")) == asked, "all of it is remembered"
        view = choose(port, session, view, "all")
        assert sections(press(port, session, view, "Remove from Favorites", "Beta")) == ["All Design Skills"]
        assert titles(port.search(session, "дом")) == ["Acme"]


def test_design_skills_use_the_site_map(data):
    site = designs()
    site.table["GET getdesign.md/assets/main-Ab1.js"] = "nothing here"
    site.table["GET getdesign.md/api/cli/downloads"] = (500, "")
    with drive("design-skills", data, site) as port:
        assert titles(port.open("search-design-skills")[1]) == ["Linear App"]


# --- storybook-search -------------------------------------------------------------------------

def test_storybook_search(data):
    entry = lambda title, name, kind="story": {"id": f"{title}--{name}".lower(), "title": title, "name": name, "type": kind, "importPath": f"./src/{title}.tsx"}
    entries = {e["id"]: e for e in (entry("Кнопка", "Primary"), entry("Button", "Docs", "docs"), entry("Button", "Large"))}
    site = Site({"GET storybook.test/ui/index.json": {"v": 5, "entries": entries}, "GET old.test/stories.json": {"stories": {"a--b": {"title": "Old", "name": "B"}}}})
    given = {"preferences": {"baseUrl": "http://storybook.test/ui/index.html?path=/x"}}
    with drive("storybook-search", data, site) as port:
        session, view = port.open("index")
        assert "Storybook Address Missing" in says(view) and action(view, "Open Settings") and not site.calls
        session, view = recovers(port, site, "index", [TROUBLES[0], TROUBLES[2], TROUBLES[3]], **given)
        assert titles(view) == ["Кнопка - Primary", "Button - Docs", "Button - Large"]
        press(port, session, view, "Open in Storybook", "Button - Docs")
        assert opened(port) == "http://storybook.test/ui/?path=/docs/button--docs"
        view = port.search(session, "кнопка")
        assert titles(view) == ["Кнопка - Primary"]
        press(port, session, view, "Copy Import Path", "Кнопка - Primary")
        assert copied(port) == "./src/Кнопка.tsx"
        given["preferences"]["nameFilterRegExp"] = "^(Docs|Large)$"
        assert titles(port.open("index", **given)[1]) == ["Button - Docs", "Button - Large"]
        given["preferences"]["nameFilterRegExp"] = "(("
        assert "Filter Not Valid" in says(port.open("index", **given)[1])
        assert titles(port.open("index", preferences={"baseUrl": "http://old.test"})[1]) == ["Old - B"]


# --- asyncapi ---------------------------------------------------------------------------------

GOOD = "asyncapi: '2.6.0'\ninfo:\n  title: Заказы 🚀\n  version: 1.0.0\nchannels: {}\n"
BAD = GOOD.replace("  version: 1.0.0\n", "").replace("channels: {}", "channels:\n  'a/{id}': {}")


def asyncapi():
    info = {"$id": "http://asyncapi.com/definitions/2.6.0/info.json", "type": "object", "required": ["title", "version"]}
    schema = {"$id": "http://asyncapi.com/definitions/2.6.0/asyncapi.json", "type": "object", "required": ["asyncapi", "info", "channels"],
              "properties": {"info": {"$ref": "http://asyncapi.com/definitions/2.6.0/info.json"}}, "definitions": {"http://asyncapi.com/definitions/2.6.0/info.json": info}}
    return Site({"GET asyncapi.com/schema-store/2.6.0.json": schema})


def studio(document):
    return "https://studio.asyncapi.com/?base64=" + base64.b64encode(document.encode()).decode().replace("+", "%2B").replace("/", "%2F").replace("=", "%3D")


def test_asyncapi_validates_what_is_typed(data):
    site = asyncapi()
    with drive("asyncapi", data, site) as port:
        session, view = port.open("validate")
        view = press(port, session, view, "Validate", document=" ", error="You must provide")
        assert items(view, "Form.TextArea")[0]["error"] and not site.calls
        view = press(port, session, view, "Validate", document=GOOD)
        assert notice(view) == "Your AsyncAPI document is valid" and "Заказы" not in str(site.calls), "the document stays here"
        press(port, session, view, "Open Checked Document in AsyncAPI Studio")
        assert opened(port) == studio(GOOD)
        for down, words in TROUBLES:
            site.down = down if down[0] != 404 else (503, "")
            view = press(port, session, view, "Validate", document=GOOD, error=words if down[0] != 404 else "has problems")
        site.down = None
        page = press(port, session, view, "Validate", document=BAD)
        assert 'info: lacks the field "version"' in says(page).replace("*", "") and "without a parameter" in says(page), says(page)
        press(port, session, page, "Copy Errors")
        assert copied(port).startswith('info: lacks the field "version"\nchannels › a/{id}: ')
        press(port, session, page, "Open in AsyncAPI Studio")
        assert opened(port) == studio(BAD)
        view = port.act(session, page["root"]["props"]["backActionId"])
        for document, words in [("a: b: c", "neither YAML nor JSON"), ("{}", "asyncapi"), (GOOD.replace("2.6.0", "9.9.9"), "no version 9.9.9")]:
            page = press(port, session, view, "Validate", document=document)
            assert words in says(page), says(page)
            view = port.act(session, page["root"]["props"]["backActionId"])


def test_asyncapi_opens_studio(data):
    with drive("asyncapi", data) as port:
        session, view = port.open("open-in-studio")
        view = press(port, session, view, "Open in AsyncAPI Studio", document="", error="You must provide")
        view = press(port, session, view, "Open in AsyncAPI Studio", document=GOOD)
        assert opened(port) == studio(GOOD)
        press(port, session, view, "Open in AsyncAPI Studio", document="x" * 50_000, error="Document Too Long")
        assert len(port.calls) == 1


def test_asyncapi_reads_the_clipboard(data):
    site, held = asyncapi(), {"text": GOOD}
    with drive("asyncapi", data, site, {"host.clipboard.read": lambda _: dict(held)}) as port:
        assert port.open("validate-clipboard")[1]["message"] == "Your AsyncAPI document is valid"
        port.open("open-in-studio-clipboard")
        assert opened(port) == studio(GOOD) and len(port.calls) == 3
        held["text"] = BAD
        port.open("validate-clipboard", error='Your AsyncAPI document is invalid: info: lacks the field "version"')
        site.down = (500, "")
        port.open("validate-clipboard", error="has problems")
        held["text"] = " "
        for command in ("validate-clipboard", "open-in-studio-clipboard"):
            port.open(command, error="Your clipboard is empty")


if __name__ == "__main__":
    run(globals())
