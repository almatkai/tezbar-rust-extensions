"""Exercise knowledge port executables with the beta.24 JSONL wire format."""
import argparse
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import importlib.util
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Thread
from urllib.parse import parse_qs, urlsplit

ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location(
    "wave4_protocol", ROOT.parents[1] / "rust-ports-wave4/search-reference/tests/test_protocol.py"
)
wire = importlib.util.module_from_spec(spec)
spec.loader.exec_module(wire)
wire.ROOT = ROOT

CATALOG = {
    "prompts": [{"name": "Code", "prompts": [{"id": "fixture", "title": "Explain a Diff",
                 "prompt": "Describe the exact changes."}]}],
    "presets": [{"name": "Writing", "presets": [{"id": "fixture", "name": "Brief Writer",
                 "instructions": "Write a summary."}]}],
    "quicklinks": [{"name": "Web", "quicklinks": [
        {"id": "fixture", "name": "Example Search", "link": "https://example.com/?q={argument}"},
        {"id": "local", "name": "Local Only", "link": "raycast://extensions/raycast/settings"},
    ]}],
    "themes": [{"name": "Blue Sky", "slug": "alex/blue-sky", "appearance": "light",
                "colors": {"background": "#AABBCC"}}],
    "snippets": [{"name": "Text", "snippets": [{"id": "fixture", "name": "Mail Footer",
                  "text": "Regards, Alex", "keyword": "footer"}]}],
}


@contextmanager
def fixture():
    class Server(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            assert self.path.startswith("/api/")
            key = self.path.rsplit("/", 1)[-1]
            body = json.dumps(CATALOG[key]).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(body)

    http = ThreadingHTTPServer(("127.0.0.1", 0), Server)
    thread = Thread(target=http.serve_forever, daemon=True)
    thread.start()
    try:
        yield f"http://127.0.0.1:{http.server_address[1]}"
    finally:
        http.shutdown()
        http.server_close()
        thread.join()


def git(temp):
    root = temp / "roots"
    repo = root / "project"
    marker = repo / ".git"
    marker.mkdir(parents=True)
    (marker / "objects").mkdir()
    (marker / "refs" / "heads").mkdir(parents=True)
    (marker / "HEAD").write_text("ref: refs/heads/main\n", encoding="utf-8")
    worktree = root / "linked"
    worktree.mkdir()
    metadata = marker / "worktrees" / "linked"
    metadata.mkdir(parents=True)
    (metadata / "HEAD").write_text("ref: refs/heads/secondary\n", encoding="utf-8")
    (metadata / "commondir").write_text("../..\n", encoding="utf-8")
    (worktree / ".git").write_text(f"gitdir: {metadata.as_posix()}\n", encoding="utf-8")
    prefs = {"repoScanPath": str(root)}
    with wire.Process("git-repos", temp / "git", "", effects={
        "host.dialog.confirm": lambda _: {"response": 0},
    }) as p:
        view = p.open("list", "list", preferences=prefs)
        assert wire.titles(view) == ["linked", "project"], view
        view = p.search("list", "project")
        assert "main" in wire.rows(view)[0]["subtitle"], view
        assert wire.titles(view) == ["project"], view
        removal = p.open("remove", "remove-repo", preferences=prefs)
        assert wire.titles(removal) == ["project"], removal
        clone = p.open("clone", "clone-repo", preferences=prefs)
        assert clone["root"]["type"] == "Form", clone
        p.act("clone", wire.action(clone, "Clone Repository"),
              directory=str(root), url="file:///tmp/invalid", error="HTTPS repository URL")
        p.act("clone", wire.action(clone, "Clone Repository"),
              directory=str(temp), url="https://example.com/repo.git", error="configured scan directories")
        assert repo.is_dir() and worktree.is_dir() and not p.calls
        clean = root / "clean"
        (clean / ".git/objects").mkdir(parents=True)
        (clean / ".git/refs/heads").mkdir(parents=True)
        (clean / ".git/HEAD").write_text("ref: refs/heads/main\n", encoding="utf-8")
        removal = p.call("remove", "refresh-session")
        move = wire.action(removal, "Move to Trash", "clean")
        dirty = clean / "untracked.txt"
        dirty.write_text("fixture", encoding="utf-8")
        p.act("remove", move, error="uncommitted changes or untracked files")
        assert not p.calls
        dirty.unlink()
        p.act("remove", move)
        assert p.calls[-1][1]["buttons"] == ["Cancel", "Move to Trash"]
        assert clean.is_dir()


def obsidian(temp):
    vault = temp / "vault"
    (vault / ".obsidian").mkdir(parents=True)
    (vault / "Inbox").mkdir()
    (temp / "outside").mkdir()
    with wire.Process("obsidian-smart-capture", temp / "obs", "",
                      effects={"host.selection.read": lambda _: "First line\nSecond line"}) as p:
        view = p.open("capture", "capture", preferences={"vaultPath": str(vault), "captureFolder": "Inbox"})
        submit = wire.action(view, "Capture Note")
        fields = {f["props"]["id"]: f["props"] for f in view["root"]["children"] if "id" in f["props"]}
        assert fields["highlight"]["defaultValue"] == "First line\nSecond line"
        assert fields["path"]["defaultValue"] == "Inbox"
        p.act("capture", submit, fileName="Escape", path="../outside", content="fixture", error="vault-relative")
        p.act("capture", submit, fileName="CON", path="Inbox", content="fixture", error="valid note name")
        p.act("capture", submit, fileName="Capture", path="Inbox", link="file:///test", error="HTTP or HTTPS")
        saved = p.act("capture", submit, fileName="Capture", path="Inbox",
                      content="Fixture", link="https://example.com/?a=b", highlight="First line\nSecond line")
        assert saved["message"] == "Note captured"
        expected = "Fixture\n\n<https://example.com/?a=b>\n\n> First line\n> Second line\n"
        note = vault / "Inbox/Capture.md"
        assert note.read_text(encoding="utf-8") == expected
        p.act("capture", wire.action(saved, "Capture Note"),
              fileName="Capture.md", path="Inbox", content="Overwrite", error="already exists")
        assert note.read_text(encoding="utf-8") == expected
        assert not list((temp / "outside").iterdir())


def twitter(temp):
    with wire.Process("twitter", temp / "x", "", effects={
        "host.shell.open": lambda _: True,
        "host.selection.read": lambda _: "Synthetic & selected #text",
    }) as p:
        paths = {
            "timeline": "/home",
            "mytweets": "/i/account_analytics",
            "bookmarks": "/i/bookmarks",
            "bookmark-folders": "/i/bookmarks",
            "mentions": "/notifications/mentions",
            "send-dm": "/messages/compose",
        }
        for command, path in paths.items():
            view = p.open(command, command)
            p.act(command, wire.action(view, "Open on X"))
            assert p.calls[-1][1]["target"] == f"https://x.com{path}"
        cases = [
            ("search-posts", "query", "a & b", "/search", {"q": ["a & b"], "f": ["live"]}),
            ("user_search", "query", "Demo User", "/search", {"q": ["Demo User"], "f": ["user"]}),
            ("user-profile", "username", "@Example_User", "/Example_User", {}),
            ("send", "text", "Draft with a #tag", "/intent/post", {"text": ["Draft with a #tag"]}),
        ]
        for command, key, entry, path, query in cases:
            view = p.open(command, command, arguments={key: entry})
            assert view["root"]["type"] == "Form"
            assert view["root"]["children"][0]["props"]["defaultValue"] == entry
            p.act(command, wire.action(view, "Continue on X"), **{key: entry})
            url = urlsplit(p.calls[-1][1]["target"])
            assert (url.scheme, url.netloc, url.path, parse_qs(url.query)) == ("https", "x.com", path, query)
        p.open("selected", "post-selected-text")
        url = urlsplit(p.calls[-1][1]["target"])
        assert url.path == "/intent/post"
        assert parse_qs(url.query) == {"text": ["Synthetic & selected #text"]}


def explorer(temp, origin=None):
    imports = []

    def import_link(payload):
        imports.append(payload)
        return {"status": "cancelled" if len(imports) == 1 else "created"}

    effects = {"host.quicklinks.create": import_link, "host.clipboard.write": lambda _: True,
               "host.shell.open": lambda _: True}
    with wire.Process("raycast-explorer", temp / "rx", "", effects=effects,
                      **({"TEZBAR_KNOWLEDGE_FIXTURE_ORIGIN": origin} if origin else {})) as p:
        labels = ["Explain a Diff", "Brief Writer", "Example Search", "Blue Sky", "Mail Footer"]
        for kind, label in zip(CATALOG, labels, strict=True):
            session = kind
            view = p.open(session, f"explore-{kind}")
            assert len(wire.rows(view)) >= 1, (kind, view)
            if not origin:
                if kind == "quicklinks":
                    view = p.search(session, "kotlinlang.org")
                    label = wire.titles(view)[0]
                else:
                    label = wire.titles(view)[0]
            searched = p.search(session, label)
            assert label in wire.titles(searched), (kind, searched)
            details = p.act(session, wire.action(searched, "Show Details", label))
            assert details["root"]["type"] == "Detail", details
            p.act(session, wire.action(details, "Copy Content"))
            assert p.calls[-1][0] == "host.clipboard.write"
            if kind == "quicklinks":
                action = wire.action(details, "Add to Tezbar Quick Links")
                p.act(session, action)
                created = p.act(session, action)
                assert created["message"] == "Quick Link added"
                assert imports[0] == imports[1]
                if origin:
                    assert imports[0] == {"name": "Example Search", "link": "https://example.com/?q={query}"}
                else:
                    assert imports[0]["link"].startswith("https://kotlinlang.org/")
            back = p.act(session, wire.action(details, "Back to Results"))
            assert label in wire.titles(back)
            assert not wire.titles(p.search(session, "no-such-entry-260a648b"))
            if origin and kind == "quicklinks":
                local = p.search(session, "Local Only")
                detail = p.act(session, wire.action(local, "Show Details", "Local Only"))
                assert "Add to Tezbar Quick Links" not in [a["title"] for a in detail["actions"]]


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bins", type=Path)
    parser.add_argument("--live-explorer", action="store_true")
    args = parser.parse_args()
    wire.BINS = args.bins.resolve(strict=True)
    with TemporaryDirectory(prefix="wave6-knowledge-") as folder:
        temp = Path(folder)
        git(temp)
        obsidian(temp)
        twitter(temp)
        if args.live_explorer:
            explorer(temp)
        else:
            with fixture() as origin:
                explorer(temp, origin)
    print("Git Repos, Obsidian Smart Capture, X.com, and Raycast Explorer JSONL checks passed")
