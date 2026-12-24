"""Protocol tests for the framework-docs lane. Run through tools/verify.py."""
from pathlib import Path
import sys

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
OPEN = {"host.shell.open": True, "host.clipboard.write": True}
RAW = "raw.githubusercontent.com"


def site(pages):
    """Answers (host, path) from `pages`; anything else is a 404."""
    def answer(_method, host, path, *_):
        reply = pages.get(host + path, (404, "missing"))
        return reply if isinstance(reply, tuple) else (200, reply)
    return answer


def port(slug, data, origin, effects=OPEN):
    return Port(BINS, LANE, slug, data, effects, origin)


def text(view):
    return view["root"]["props"]["markdown"]


def dropdown(view):
    return view["root"]["props"]["searchBarAccessory"]


def options(view):
    return [(o["props"]["value"], o["props"]["title"]) for o in dropdown(view)["children"]]


def sections(view):
    return [n["props"]["title"] for n in nodes(view["root"]) if n["type"] == "List.Section"]


def row(view, title):
    return next(i for i in items(view) if i["title"] == title)


def more(p, session):
    return p.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def goes_back(p, session, view):
    return p.act(session, view["root"]["props"]["backActionId"])


def fails_then_recovers(slug, command, data, good, expected):
    """A dead server, bad data and an empty answer each show a screen; Refresh then works."""
    now = {"answer": (503, "down")}

    def answer(*call):
        return now["answer"] if now["answer"] else site(good)(*call)

    with web(answer) as (origin, seen):
        with port(slug, data, origin) as p:
            session, view = p.open(command)
            assert titles(view, "List.EmptyView") == ["Could not load the list"], view
            assert "HTTP 503" in items(view, "List.EmptyView")[0]["description"], view
            before = len(seen)
            assert p.search(session, expected)["mode"] == "unchanged"
            assert len(seen) == before, "Typing asked a failed server again"
            for bad in [(429, "slow down"), (404, "gone"), (200, "{ not json"), (200, "{}")]:
                now["answer"] = bad
                view = p.act(session, action(view, "Refresh"))
                assert titles(view, "List.EmptyView") == ["Could not load the list"], (bad, view)
            now["answer"] = None
            view = p.act(session, action(view, "Refresh"))
            assert expected in titles(view), view
            assert view["refreshMs"] is None
            p.dispose(session)


# --- Next.js -----------------------------------------------------------------------------------

NEXT_TREE = "api.github.com/repos/vercel/next.js/git/trees/canary:docs"
NEXT_RAW = RAW + "/vercel/next.js/canary/docs/"
NEXT = {
    NEXT_TREE: {"tree": [
        {"type": "blob", "path": "index.mdx"},
        {"type": "tree", "path": "01-app"},
        {"type": "blob", "path": "01-app/02-guides/index.mdx"},
        {"type": "blob", "path": "01-app/02-guides/fast-images.mdx"},
        {"type": "blob", "path": "02-pages/02-guides/fast-images.mdx"},
    ]},
    NEXT_RAW + "01-app/02-guides/fast-images.mdx":
        "---\ntitle: Quick pictures\ndescription: About pictures\n---\n{/* note */}\n<AppOnly>\nFor app\n</AppOnly>\n"
        "<PagesOnly>\nFor pages\n</PagesOnly>\nSee [guides](/docs/app/guides).\n```js filename=\"a.js\"\nrun()\n```\n",
    NEXT_RAW + "02-pages/02-guides/fast-images.mdx":
        "---\ntitle: Pictures in Pages\nsource: app/guides/fast-images\n---\n{/* generated */}\n",
}


def test_nextjs_lists_filters_and_reads_pages(data):
    with web(site(NEXT)) as (origin, seen):
        with port("nextjs-docs", data, origin) as p:
            session, view = p.open("index")
            assert titles(view) == ["Introduction", "Guides", "Fast Images", "Fast Images"], titles(view)
            assert sections(view) == ["Overview", "App Router: Guides", "Pages Router: Guides"], sections(view)
            assert options(view)[0] == ("all", "All")
            p.act(session, action(view, "Open in Browser", row(view, "Guides")))
            assert p.calls[-1] == ("host.shell.open", {"target": "https://nextjs.org/docs/app/guides"}), p.calls

            view = p.act(session, dropdown(view)["props"]["actionId"], value="pages/")
            assert titles(view) == ["Fast Images"], view
            page = p.act(session, action(view, "Read Page"))
            shown = text(page)
            assert "Pictures in Pages" in shown and "For pages" in shown and "For app" not in shown, shown
            assert "https://nextjs.org/docs/app/guides" in shown and "```js\nrun()\n```" in shown, shown
            p.act(session, action(page, "Copy URL"))
            assert p.calls[-1][1] == {"text": "https://nextjs.org/docs/pages/guides/fast-images"}, p.calls
            assert titles(goes_back(p, session, page)) == ["Fast Images"]
            p.dispose(session)
        with port("nextjs-docs", data, origin) as p:
            _, view = p.open("index")
            assert dropdown(view)["props"]["value"] == "pages/", "The router choice was not kept"
        trees = [call for call in seen if call[1] == "api.github.com"]
        assert len(trees) == 1 and trees[0][3] == "recursive=1", trees


def test_nextjs_page_failure_recovers(data):
    pages = dict(NEXT)
    path = NEXT_RAW + "01-app/02-guides/fast-images.mdx"
    pages[path] = (500, "down")
    with web(site(pages)) as (origin, _):
        with port("nextjs-docs", data, origin) as p:
            session, view = p.open("index")
            view = p.act(session, action(view, "Read Page", row(view, "Fast Images")))
            assert "Could not load this page" in text(view) and "HTTP 500" in text(view), view
            pages[path] = NEXT[path]
            view = p.act(session, action(view, "Refresh"))
            assert "For app" in text(view) and "For pages" not in text(view), view


def test_nextjs_recovers(data):
    fails_then_recovers("nextjs-docs", "index", data, NEXT, "Guides")


# --- React -------------------------------------------------------------------------------------

REACT_RAW = RAW + "/reactjs/react.dev/main/src/sidebar"
REACT = {
    REACT_RAW + "Reference.json": {"routes": [
        {"title": "useState", "path": "/reference/react/useState"},
        {"title": "<Suspense>", "path": "/reference/react/Suspense", "version": "canary"}]},
    REACT_RAW + "Learn.json": {"routes": [{"title": "Quick Start", "path": "/learn"}]},
    REACT_RAW + "Blog.json": {"routes": [{"title": "Ж news 🚀", "path": "/blog/news"}]},
    REACT_RAW + "Community.json": {"routes": [{"title": "Team", "path": "/community/team"}]},
}


def test_react_searches_and_opens(data):
    with web(site(REACT)) as (origin, _):
        with port("react-docs", data, origin) as p:
            session, view = p.open("index")
            assert titles(view) == ["useState", "<Suspense>", "Quick Start", "Team", "Ж news 🚀"], titles(view)
            assert row(view, "<Suspense>")["accessories"] == [{"text": "canary components"}], view
            assert titles(p.search(session, "Ж")) == ["Ж news 🚀"]
            view = p.search(session, "use stat")
            assert titles(view) == ["useState"] and not sections(view), view
            p.act(session, action(view, "Open in Browser"))
            assert p.calls == [("host.shell.open", {"target": "https://react.dev/reference/react/useState"})], p.calls
            view = p.search(session, "zzzz")
            assert titles(view, "List.EmptyView") == ["No matches"], view


def test_react_keeps_an_older_copy_when_an_update_fails(data):
    pages = dict(REACT)
    with web(site(pages)) as (origin, seen):
        with port("react-docs", data, origin) as p:
            session, view = p.open("index")
            pages[REACT_RAW + "Blog.json"] = (500, "down")
            view = p.act(session, action(view, "Refresh"))
            assert "useState" in titles(view), view
            assert view["effects"][0]["title"].startswith("Showing an older copy: "), view
            before = len(seen)
            p.search(session, "use")
            assert len(seen) == before
        # A damaged copy on disk is replaced, not fatal.
        (data / "pages/storage.json").write_text("{broken", encoding="utf-8")
        pages.update(REACT)
        with port("react-docs", data, origin) as p:
            assert "useState" in titles(p.open("index")[1])


def test_react_recovers(data):
    fails_then_recovers("react-docs", "index", data, REACT, "useState")


# --- Supabase ----------------------------------------------------------------------------------

def sitemap(paths):
    return "<urlset>" + "".join(f"<url><loc>https://supabase.com/docs/{p}</loc></url>" for p in paths) + "</urlset>"


SUPABASE = {"supabase.com/docs/sitemap.xml": sitemap(
    ["guides/auth", "reference/csharp/sign-in", "guides/auth/social-login"])}


def test_supabase_groups_opens_and_copies(data):
    with web(site(SUPABASE)) as (origin, _):
        with port("supabase-docs", data, origin) as p:
            session, view = p.open("search-documentation")
            assert titles(view) == ["Auth", "Social Login", "Sign In"], titles(view)
            assert sections(view) == ["Auth", "C# Reference"], sections(view)
            item = row(view, "Social Login")
            p.act(session, action(view, "Open in Browser", item))
            p.act(session, action(view, "Copy URL", item))
            link = "https://supabase.com/docs/guides/auth/social-login"
            assert p.calls == [("host.shell.open", {"target": link}), ("host.clipboard.write", {"text": link})], p.calls


def test_supabase_loads_long_lists_in_parts(data):
    pages = {"supabase.com/docs/sitemap.xml": sitemap([f"guides/db/page-{n}" for n in range(250)])}
    with web(site(pages)) as (origin, seen):
        with port("supabase-docs", data, origin) as p:
            session, view = p.open("search-documentation")
            assert len(items(view)) == 100 and view["root"]["props"]["pagination"] == {"hasMore": True}
            assert len(items(more(p, session))) == 200
            view = more(p, session)
            assert len(items(view)) == 250 and view["root"]["props"]["pagination"] == {"hasMore": False}
            assert titles(p.search(session, "page 249"))[0] == "Page 249"
        assert len(seen) == 1, seen


def test_supabase_recovers(data):
    fails_then_recovers("supabase-docs", "search-documentation", data, SUPABASE, "Social Login")


# --- shadcn/ui ---------------------------------------------------------------------------------

SHAD_API = "api.github.com/repos/shadcn-ui/ui/contents/apps/v4/"
SHADCN = {
    "ui.shadcn.com/llms.txt":
        "# shadcn/ui\n## Overview\n- [CLI](https://ui.shadcn.com/docs/cli): Command line\n"
        "## Dark Mode\n- [Vite](https://ui.shadcn.com/docs/dark-mode/vite): Themes\n",
    SHAD_API + "content/docs/components/radix": [
        {"name": "input-otp.mdx", "type": "file"}, {"name": "meta.json", "type": "file"}],
    RAW + "/shadcn-ui/ui/main/apps/v4/content/docs/components/radix/input-otp.mdx":
        "---\ntitle: Input OTP\ndescription: One-time codes.\nlinks:\n  doc: https://input-otp.rodz.dev\n---\nBody",
    SHAD_API + "app/(app)/examples": [{"name": "dashboard", "type": "dir"}, {"name": "layout.tsx", "type": "file"}],
    "ui.shadcn.com/r/registries.json": [
        {"name": "@acme", "url": "https://acme.dev/r/{style}/{name}.json", "homepage": "https://acme.dev/ui",
         "description": "Acme parts"}],
    "acme.dev/r/new-york/registry.json": {"items": [
        {"name": "fancy-card", "title": "Fancy Card", "type": "registry:ui", "description": "A *card*",
         "dependencies": ["motion"], "registryDependencies": ["button"]},
        {"name": "bad; rm", "title": "Odd"}]},
}


def test_shadcn_documentation(data):
    with web(site(SHADCN)) as (origin, _):
        with port("shadcn-ui", data, origin) as p:
            session, view = p.open("search-documentation")
            assert titles(view) == ["CLI", "Vite"] and sections(view) == ["Overview", "Dark Mode"], view
            view = p.search(session, "dark vite")
            p.act(session, action(view, "Open in Browser", row(view, "Vite")))
            assert p.calls == [("host.shell.open", {"target": "https://ui.shadcn.com/docs/dark-mode/vite"})], p.calls


def test_shadcn_components(data):
    with web(site(SHADCN)) as (origin, _):
        with port("shadcn-ui", data, origin) as p:
            session, view = p.open("search-components")
            assert titles(view) == ["Input OTP"], view
            for tool, command in [("npm", "npx shadcn@latest add input-otp"),
                                  ("pnpm", "pnpm dlx shadcn@latest add input-otp"),
                                  ("Yarn", "yarn shadcn@latest add input-otp"),
                                  ("Bun", "bunx --bun shadcn@latest add input-otp")]:
                p.act(session, action(view, f"Copy Add Component [{tool}]"))
                assert p.calls[-1] == ("host.clipboard.write", {"text": command}), p.calls
            p.act(session, action(view, "Open in Browser"))
            assert p.calls[-1][1] == {"target": "https://ui.shadcn.com/docs/components/radix/input-otp"}, p.calls
            page = p.act(session, action(view, "Show Details"))
            assert "One\\-time codes" in text(page), page
            assert items(page, "Detail.Metadata.Link")[0]["target"] == "https://input-otp.rodz.dev/", page
            assert titles(goes_back(p, session, page)) == ["Input OTP"]


def test_shadcn_examples(data):
    with web(site(SHADCN)) as (origin, _):
        with port("shadcn-ui", data, origin) as p:
            session, view = p.open("search-examples")
            assert titles(view) == ["Dashboard"], view
            p.act(session, action(view, "Open in Browser"))
            p.act(session, action(view, "Open in GitHub"))
            assert [call[1]["target"] for call in p.calls] == [
                "https://ui.shadcn.com/examples/dashboard",
                "https://github.com/shadcn-ui/ui/tree/main/apps/v4/app/(app)/examples/dashboard"], p.calls


def test_shadcn_registries(data):
    pages = dict(SHADCN)
    listing = "acme.dev/r/new-york/registry.json"
    pages[listing] = (500, "down")
    with web(site(pages)) as (origin, _):
        with port("shadcn-ui", data, origin) as p:
            session, view = p.open("search-registries")
            p.act(session, action(view, "Copy Registry Name"))
            p.act(session, action(view, "Copy Registry URL"))
            p.act(session, action(view, "Visit Website"))
            assert [list(call[1].values())[0] for call in p.calls] == [
                "@acme", "https://acme.dev/r/{style}/{name}.json", "https://acme.dev/ui"], p.calls
            view = p.search(session, "acme")
            view = p.act(session, action(view, "View Components"))
            assert "HTTP 500" in items(view, "List.EmptyView")[0]["description"], view
            pages[listing] = SHADCN[listing]
            view = p.act(session, action(view, "Refresh"))
            assert titles(view) == ["Fancy Card", "Odd"], view
            card = next(n for n in nodes(view["root"]) if n["type"] == "List.Item.Detail")
            assert "A \\*card\\*" in card["props"]["markdown"], card
            assert [n["props"].get("text") for n in card["metadata"]["children"]] == [None, "motion", "button"], card
            p.act(session, action(view, "Copy Add Component [npm]", row(view, "Fancy Card")))
            assert p.calls[-1][1] == {"text": "npx shadcn@latest add @acme/fancy-card"}, p.calls
            assert len(row(view, "Odd")["actionIds"]) == 2, "An unsafe name was offered as a command"
            assert titles(p.search(session, "fancy")) == ["Fancy Card"]
            view = goes_back(p, session, p.search(session, ""))
            assert titles(view) == ["@acme"] and view["root"]["props"]["searchText"] == "acme", view


def test_shadcn_recovers(data):
    for command, expected in [("search-documentation", "CLI"), ("search-components", "Input OTP"),
                              ("search-examples", "Dashboard"), ("search-registries", "@acme")]:
        fails_then_recovers("shadcn-ui", command, data / command, SHADCN, expected)


# --- Laravel -----------------------------------------------------------------------------------

ARTISAN = RAW + "/KevinBatdorf/artisan-api/main/lib/data/"
LARAVEL = {
    ARTISAN + "index.ts": 'const commands = {\n\t"13.x": v13,\n\t"12.x": v12,\n}\n',
    ARTISAN + "13.x.json": [
        {"name": "_complete"},
        {"name": "make:model", "description": "Create a model", "synopsis": "make:model [-m] <name>", "aliases": [],
         "arguments": [{"name": "name", "description": "The model", "required": True, "default": None}],
         "options": [{"name": "migration", "description": "Also migrate", "value_required": False,
                      "value_optional": False}]},
        {"name": "serve", "description": "Serve the app", "synopsis": "serve", "aliases": [], "arguments": [],
         "options": []}],
    ARTISAN + "12.x.json": [{"name": "old:command", "description": "Old", "synopsis": "old:command"}],
}


def test_laravel_shows_commands_for_each_version(data):
    with web(site(LARAVEL)) as (origin, _):
        with port("laravel-artisan", data, origin) as p:
            session, view = p.open("index")
            assert titles(view) == ["make:model", "serve"], view
            assert options(view) == [("13.x", "13.x"), ("12.x", "12.x")], options(view)
            shown = items(view, "List.Item.Detail")[0]["markdown"]
            assert "php artisan make:model [-m] <name>" in shown and "`--migration` (no value)" in shown, shown
            found = p.search(session, "modle")
            assert titles(found) == ["make:model"], found
            p.act(session, action(found, "Copy to Clipboard"))
            p.act(session, action(found, "Copy with php artisan"))
            assert [call[1]["text"] for call in p.calls] == ["make:model", "php artisan make:model"], p.calls
            view = p.search(session, "")
            view = p.act(session, dropdown(view)["props"]["actionId"], value="12.x")
            assert titles(view) == ["old:command"], view
        with port("laravel-artisan", data, origin) as p:
            _, view = p.open("index")
            assert titles(view) == ["old:command"] and dropdown(view)["props"]["value"] == "12.x", view


def test_laravel_asks_ai_and_explains_a_missing_provider(data):
    replies = [RuntimeError("no provider"), "It makes a **model**. ![x](https://example.com/x.png)"]
    effects = {**OPEN, "host.settings.open": True, "host.ai.ask": lambda _: replies.pop(0)}
    with web(site(LARAVEL)) as (origin, _):
        with port("laravel-artisan", data, origin, effects) as p:
            session, view = p.open("index")
            view = p.act(session, action(view, "Ask AI", row(view, "make:model")))
            assert "did not answer" in text(view), view
            assert "make:model" in p.calls[0][1]["prompt"] and "13.x" in p.calls[0][1]["prompt"], p.calls
            p.act(session, action(view, "Open Settings"))
            assert p.calls[-1] == ("host.settings.open", {"section": "ai"}), p.calls
            view = p.act(session, action(view, "Try Again"))
            assert "It makes a **model**" in text(view) and "![" not in text(view), view
            assert titles(goes_back(p, session, view)) == ["make:model", "serve"]
            assert [call[0] for call in p.calls].count("host.ai.ask") == 2, p.calls


def test_laravel_version_failure_keeps_the_version_menu(data):
    pages = {**LARAVEL, ARTISAN + "13.x.json": (500, "down")}
    with web(site(pages)) as (origin, _):
        with port("laravel-artisan", data, origin) as p:
            session, view = p.open("index")
            assert titles(view, "List.EmptyView") == ["Could not load the list"], view
            view = p.act(session, dropdown(view)["props"]["actionId"], value="12.x")
            assert titles(view) == ["old:command"], view


def test_laravel_recovers(data):
    fails_then_recovers("laravel-artisan", "index", data, LARAVEL, "make:model")


if __name__ == "__main__":
    run(globals())
