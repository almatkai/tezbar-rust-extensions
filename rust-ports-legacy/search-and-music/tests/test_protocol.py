"""Exercise all pinned commands with loopback provider responses and beta.24 host effects."""
import argparse
from contextlib import contextmanager
import csv
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Thread
from time import sleep
from urllib.parse import parse_qs, urlsplit

import wire

ROOT = Path(__file__).resolve().parents[1]
PINS = json.loads((ROOT / "source-pins.json").read_bytes())
KEY = "synthetic-kagi-key"
TOKEN = "synthetic-kagi-session"
TRACK = "https://open.spotify.com/track/fixture"
NAVIGATION = "https://www.youtube.com/watch?v=fixture"
ADAPTERS = {
    "toSpotify": "spotify", "toYouTube": "youTube", "toAppleMusic": "appleMusic",
    "toDeezer": "deezer", "toSoundCloud": "soundCloud", "toTidal": "tidal",
    "toQobuz": "qobuz", "toBandcamp": "bandcamp", "toPandora": "pandora",
}


def verify_pins(queue):
    with queue.open(encoding="utf-8", newline="") as stream:
        rows = {int(row["position"]): row for row in csv.DictReader(stream)}
    for slug, pin in PINS.items():
        row = rows[pin["waveRow"]]
        for field in ("storeId", "storeUrl", "sourceCommit"):
            assert row[field] == pin[field], (slug, field)
        source = ROOT / "upstream" / slug
        manifest = (source / "package.json").read_bytes()
        assert hashlib.sha256(manifest).hexdigest() == pin["sourceManifestSha256"], slug
        upstream = json.loads(manifest)
        native = wire.manifest(slug)
        assert native["id"] == pin["nativeId"]
        assert native["replaces"] == [f"raycast.{slug}", pin["storeId"]]
        assert native["platforms"] == upstream.get("platforms", ["macOS"]) == pin["platforms"]
        for current in (native, upstream):
            commands = {command["name"]: command["mode"] for command in current["commands"]}
            assert len(commands) == len(current["commands"])
            assert commands == pin["ordinaryModes"], slug
        for a, b in zip(upstream["commands"], native["commands"]):
            assert a.get("disabledByDefault", False) == b.get("disabledByDefault", False)
            assert b["launcher"]["id"] == f"extcmd:raycast.{slug}:{a['name']}"
        assert (ROOT / slug / native["icon"]).read_bytes() == (source / "assets" / upstream["icon"]).read_bytes()


@contextmanager
def service():
    requests = []

    class Provider(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def handle_request(self):
            url = urlsplit(self.path)
            query = parse_qs(url.query)
            auth = self.headers.get("Authorization")
            length = int(self.headers.get("Content-Length", "0"))
            body = json.loads(self.rfile.read(length)) if length else None
            requests.append((self.command, url.path, query, auth, body))
            status = 200
            redirect = False
            if url.path == "/complete/search":
                assert self.command == "GET" and body is None and auth is None
                assert query["ds"] == ["yt"] and query["output"] == ["chrome"]
                phrase = query["q"][0]
                result = [phrase, [phrase, phrase + " lesson", NAVIGATION], ["", "", "Fixture Channel"],
                          [], {"google:suggesttype": ["QUERY", "QUERY", "NAVIGATION"]}]
                if phrase == "unavailable":
                    status = 503
            elif url.path == "/api/autosuggest":
                assert self.command == "GET" and body is None and auth is None
                phrase = query["q"][0]
                result = [phrase, [phrase, phrase + " examples"]]
            elif url.path == "/api/v1/search":
                assert self.command == "POST" and auth == f"Bearer {KEY}"
                assert query == {}
                result = {"data": {"search": [
                    {"title": "Fixture Web Result", "url": "https://example.test/kagi", "snippet": "Fixture snippet"},
                    {"title": "Unsafe Result", "url": "file:///tmp/test"},
                ]}}
                if body["query"] == "redirect":
                    status, redirect = 307, True
                if body["query"] == "empty":
                    result = {"data": {"search": []}}
                if body["query"] == "unauthorized":
                    status = 401
            elif url.path == "/api/v0/fastgpt":
                assert self.command == "POST" and auth == f"Bot {KEY}"
                assert query == {} and body == {"query": "What is Rust?", "web_search": True}
                sleep(7.25)
                result = {"data": {"output": "Rust is a **fixture answer**.", "references": [
                    {"title": "Fixture Reference", "url": "https://example.test/reference"}
                ]}}
            elif url.path.endswith("/api/search"):
                assert self.command == "POST" and auth is None and query == {"v": ["1"]}
                adapters = body.get("adapters", ["spotify", "appleMusic", "youTube"])
                result = dict(title="Fixture Track", description="Fixture Artist",
                              type="song", universalLink="fixture & track",
                              audio="https://example.test/audio.mp3", links=[
                    {"type": adapter, "url": f"https://example.test/{adapter}", "isVerified": True}
                    for adapter in adapters
                ])
                if body["link"].endswith("/limited"):
                    status = 429
                if body["link"].endswith("/missing"):
                    result["links"] = [{"type": adapter, "url": f"https://example.test/{adapter}",
                                        "notAvailable": True} for adapter in adapters]
                if body["link"].endswith("/absolute"):
                    result["universalLink"] = "https://converter.example.test/?id=current%2Fformat"
                if body["link"].endswith("/invalid"):
                    status = 400
            else:
                status, result = 500, {"error": "Unexpected request"}
            data = json.dumps(result, ensure_ascii=False).encode("utf-8")
            self.send_response(status)
            if redirect:
                self.send_header("Location", f"http://127.0.0.1:{self.server.server_port}/redirect-target")
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        do_GET = handle_request
        do_POST = handle_request

    with ThreadingHTTPServer(("127.0.0.1", 0), Provider) as server:
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield f"http://127.0.0.1:{server.server_port}", requests
        finally:
            server.shutdown()
            thread.join()


def open_url(process):
    method, params = next((m, p) for m, p in reversed(process.calls) if m == "host.shell.open")
    assert method == "host.shell.open" and set(params) == {"target"}
    return urlsplit(params["target"])


def test_kagi(data, origin, requests):
    effects = {
        "host.shell.open": lambda _: True,
        "host.clipboard.write": lambda _: {"ok": True},
        "host.window.visibility": lambda _: True,
        "host.settings.open": lambda _: True,
        "host.dialog.confirm": lambda _: {"response": 1},
    }
    prefs = {"apiKey": KEY, "token": f"https://kagi.com/search?token={TOKEN}"}
    with wire.Process("kagi-search", data, origin, effects) as proc:
        proc.open("k", "index", preferences=prefs)
        view = proc.search("k", "rust & tools")
        assert wire.titles(view) == ["rust & tools", "rust & tools examples"]
        assert requests[-1] == ("GET", "/api/autosuggest", {"q": ["rust & tools"]}, None, None)
        stale = wire.action(view, "Search with Kagi API", "rust & tools")
        view = proc.act("k", stale)
        assert requests[-1][4] == {"query": "rust & tools"}
        assert wire.titles(view) == ["Fixture Web Result", "rust & tools"]
        proc.act("k", stale, error="no longer available")
        proc.act("k", wire.action(view, "Copy URL to Clipboard", "Fixture Web Result"))
        assert proc.calls[-1] == ("host.clipboard.write", {"text": "https://example.test/kagi"})
        proc.act("k", wire.action(view, "Open in Browser", "Fixture Web Result"))
        assert open_url(proc).netloc == "example.test"
        assert proc.calls[-1] == ("host.window.visibility", {"visible": False})
        view = proc.search("k", "What is Rust?")
        primary = wire.rows(view)[0]["actionIds"][0]
        assert primary == wire.action(view, "Ask FastGPT", "What is Rust?")
        detail = proc.act("k", primary)
        assert detail["root"]["type"] == "Detail"
        assert "**fixture answer**" in detail["root"]["props"]["markdown"]
        proc.act("k", wire.action(detail, "Copy Answer"))
        assert proc.calls[-1][1]["text"] == "Rust is a **fixture answer**."
        proc.act("k", wire.action(detail, "Open Source: Fixture Reference"))
        assert open_url(proc).path == "/reference"
        proc.act("k", wire.action(detail, "Back to Search"))
        view = proc.search("k", "!w rust")
        proc.act("k", wire.rows(view)[0]["actionIds"][0])
        url = open_url(proc)
        assert (url.scheme, url.netloc, url.path) == ("https", "kagi.com", "/search")
        assert parse_qs(url.query) == {"q": ["!w rust"], "token": [TOKEN]}
        for phrase, expected in [
            ("redirect", "Provider returned HTTP 307"),
            ("empty", "Kagi found no results"),
            ("unauthorized", "Provider denied access"),
        ]:
            view = proc.search("k", phrase)
            view = proc.act("k", wire.action(view, "Search with Kagi API", phrase))
            assert expected in wire.titles(view)[0]
        assert not any(request[1] == "/redirect-target" for request in requests)
        assert KEY not in json.dumps(proc.calls)
        assert TOKEN not in json.dumps(requests)

    with wire.Process("kagi-search", data, origin, effects) as proc:
        history = proc.open("k", "index")
        assert wire.titles(history) == ["!w rust", "What is Rust?", "rust & tools"]
        proc.act("k", wire.action(history, "Open Extension Settings"))
        assert proc.calls[-1] == ("host.settings.open", {"section": "extensions"})
        view = proc.act("k", wire.action(history, "Clear All History"))
        assert wire.titles(view) == ["Search Kagi or enter a URL"]
        view = proc.open("disabled", "index", preferences={**prefs, "useApiForSearch": False, "fastGptShortcut": False})
        view = proc.search("disabled", "browser?")
        assert wire.rows(view)[0]["actionIds"][0] == wire.action(view, "Open in Browser", "browser?")
        proc.open("isolated", "index", preferences={"apiKey": "another-key"})
        view = proc.search("isolated", "credential isolation")
        before = len(requests)
        view = proc.act("isolated", wire.action(view, "Search with Kagi API", "credential isolation"))
        assert "synthetic Kagi API key" in wire.titles(view)[0]
        assert len(requests) == before
        proc.open("wrong-origin", "index", preferences={"token": "https://example.test/?token=never-sent"})
        view = proc.search("wrong-origin", "browser")
        proc.act("wrong-origin", wire.action(view, "Open in Browser", "browser"))
        assert parse_qs(open_url(proc).query) == {"q": ["browser"]}


def test_youtube(data, origin, requests):
    selection = {"value": {"text": "selected & # music"}, "browser_opens": True}
    effects = {
        "host.shell.open": lambda _: {"ok": selection["browser_opens"]},
        "host.clipboard.write": lambda _: {"ok": True},
        "host.clipboard.read": lambda _: {"text": "clipboard & fallback"},
        "host.selection.read": lambda _: selection["value"],
        "host.window.visibility": lambda _: None,
        "host.dialog.confirm": lambda _: {"response": 1},
    }
    with wire.Process("youtube-search", data, origin, effects) as proc:
        proc.open("y", "index")
        view = proc.search("y", "caf\u00e9 & music")
        assert wire.titles(view) == ["caf\u00e9 & music", "caf\u00e9 & music lesson", "Fixture Channel"]
        assert requests[-1] == ("GET", "/complete/search", {
            "hl": ["en-us"], "ds": ["yt"], "output": ["chrome"], "q": ["caf\u00e9 & music"]
        }, None, None)
        proc.act("y", wire.action(view, "Copy URL to Clipboard", "Fixture Channel"))
        assert proc.calls[-1] == ("host.clipboard.write", {"text": NAVIGATION})
        proc.act("y", wire.action(view, "Open in Browser", "Fixture Channel"))
        assert open_url(proc).geturl() == NAVIGATION
        view = proc.act("y", wire.action(view, "Set as Search Text", "caf\u00e9 & music lesson"))
        proc.act("y", wire.action(view, "Open in Browser", "caf\u00e9 & music lesson"))
        assert parse_qs(open_url(proc).query) == {"search_query": ["caf\u00e9 & music lesson"]}
        view = proc.search("y", "unavailable")
        assert wire.titles(view) == ["Suggestions unavailable", "unavailable"]
        result = proc.open("selected", "searchSelectText")
        assert result["mode"] == "no-view"
        assert proc.calls[-3:-1] == [("host.window.visibility", {"visible": False}),
                                    ("host.selection.read", {"kind": "text"})]
        assert parse_qs(open_url(proc).query) == {"search_query": ["selected & # music"]}
        selection["value"] = RuntimeError("Cannot read selection")
        proc.open("none", "searchSelectText", error="Select text")
        assert proc.calls[-3:] == [("host.window.visibility", {"visible": False}),
                                   ("host.selection.read", {"kind": "text"}),
                                   ("host.window.visibility", {"visible": True})]
        result = proc.open("fallback", "searchSelectText", preferences={
            "useClipboardFallback": True, "rememberSearchHistory": False
        })
        assert result["mode"] == "no-view"
        assert proc.calls[-2] == ("host.clipboard.read", {"format": "text"})
        assert parse_qs(open_url(proc).query) == {"search_query": ["clipboard & fallback"]}
        selection["browser_opens"] = False
        proc.open("blocked", "searchSelectText", preferences={"useClipboardFallback": True},
                  error="could not open the browser")
        assert proc.calls[-1] == ("host.window.visibility", {"visible": True})

    with wire.Process("youtube-search", data, origin, effects) as proc:
        view = proc.open("history", "index")
        assert wire.titles(view) == ["selected & # music", "caf\u00e9 & music lesson"]
        view = proc.act("history", wire.action(view, "Remove from History", "selected & # music"))
        assert wire.titles(view) == ["caf\u00e9 & music lesson"]
        hidden = proc.open("hidden", "index", preferences={"rememberSearchHistory": False})
        assert wire.titles(hidden) == ["Search YouTube or enter a URL"]


def test_music(data, origin, requests):
    clipboard = {"value": TRACK}
    prefs = {"instanceUrl": "https://converter.example.test"}
    effects = {
        "host.clipboard.read": lambda _: {"text": clipboard["value"]},
        "host.clipboard.write": lambda _: {"ok": True},
        "host.shell.open": lambda _: True,
        "host.settings.open": lambda _: True,
    }
    with wire.Process("idonthavespotify", data, origin, effects) as proc:
        view = proc.open("setup", "search")
        assert "self-hosted converter URL" in wire.rows(view)[0]["subtitle"]
        proc.open("public", "toSpotify", preferences={"instanceUrl": "https://idonthavespotify.sjdonado.com"},
                  error="self-hosted converter URL")
        assert not requests and not proc.calls
        proc.act("setup", wire.action(view, "Open Website"))
        assert open_url(proc).netloc == "idonthavespotify.sjdonado.com"
        view = proc.open("music", "search", preferences=prefs)
        assert proc.calls[-1] == ("host.clipboard.read", {"format": "text"})
        assert requests[-1] == ("POST", "/api/search", {"v": ["1"]}, None, {"link": TRACK})
        assert wire.titles(view) == ["Fixture Track", "Spotify", "Apple Music", "YouTube Music"]
        proc.act("music", wire.action(view, "Copy Link", "Apple Music"))
        assert proc.calls[-1] == ("host.clipboard.write", {"text": "https://example.test/appleMusic"})
        proc.act("music", wire.action(view, "Open Universal Link"))
        url = open_url(proc)
        assert url.netloc == "converter.example.test"
        assert parse_qs(url.query) == {"id": ["fixture & track"]}
        proc.act("music", wire.action(view, "Open Audio Preview"))
        assert open_url(proc).path == "/audio.mp3"
        for command, adapter in ADAPTERS.items():
            result = proc.open(command, command, preferences=prefs)
            assert result["mode"] == "no-view"
            assert requests[-1][4] == {"link": TRACK, "adapters": [adapter]}
            assert proc.calls[-1] == ("host.clipboard.write", {"text": f"https://example.test/{adapter}"})
        view = proc.search("music", "https://open.spotify.com/track/absolute")
        proc.act("music", wire.action(view, "Open Universal Link"))
        assert open_url(proc).geturl() == "https://converter.example.test/?id=current%2Fformat"

        before = len(requests)
        view = proc.search("music", "file:///private/music")
        assert wire.titles(view) == ["Could not convert link"] and len(requests) == before
        view = proc.search("music", "https://music.example.test/limited")
        assert "Rate limit" in wire.rows(view)[0]["subtitle"]
        proc.act("music", wire.action(view, "Retry"))
        assert requests[-1][4] == {"link": "https://music.example.test/limited"}
        clipboard["value"] = "https://open.spotify.com/track/missing"
        before = len(proc.calls)
        proc.open("missing", "toTidal", preferences=prefs, error="unavailable on this platform")
        assert [m for m, _ in proc.calls[before:]] == ["host.clipboard.read"]
        before = len(requests)
        for i, unexpected in enumerate(("https://localhost/private?token=not-for-music",
                                        "https://open.spotify.com.example.test/track/private")):
            clipboard["value"] = unexpected
            view = proc.open(f"unrelated-{i}", "search", preferences=prefs)
            assert wire.titles(view) == ["Paste a music link"]
            proc.open(f"unrelated-copy-{i}", "toSpotify", preferences=prefs, error="supported music link")
        assert len(requests) == before
        clipboard["value"] = ""
        proc.open("empty", "toSpotify", preferences=prefs, error="clipboard first")
        view = proc.open("self-host", "search", preferences={"instanceUrl": "fixture.example.test/app/"})
        view = proc.search("self-host", TRACK)
        assert wire.titles(view)[0] == "Fixture Track"
        assert requests[-1][1] == "/app/api/search"
        before = len(requests)
        view = proc.open("invalid-instance", "search", preferences={"instanceUrl": "https://user@host.test"})
        assert "valid HTTPS or loopback HTTP instance" in wire.rows(view)[0]["subtitle"] and len(requests) == before


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("fixture_binaries", type=Path)
    parser.add_argument("--queue", type=Path, default=ROOT.parents[1] / "rust-ports-wave1/queue.csv")
    parser.add_argument("--receipt", type=Path)
    args = parser.parse_args()
    verify_pins(args.queue)
    wire.BINS = args.fixture_binaries.resolve()
    evidence = {}
    for slug, cases, test in [
        ("kagi-search", ["index", "autocomplete", "history", "search", "FastGPT", "slow FastGPT response", "origin isolation", "provider errors"], test_kagi),
        ("youtube-search", ["index", "searchSelectText", "selection focus handoff and restore", "autocomplete", "navigation suggestion", "history", "clipboard fallback"], test_youtube),
        ("idonthavespotify", ["search", *ADAPTERS, "retry", "self-host setup and custom path", "current and legacy share links", "invalid and unavailable links", "unrelated clipboard URLs stay local"], test_music),
    ]:
        with TemporaryDirectory(prefix=f"tezbar-{slug}-") as temp, service() as (origin, requests):
            test(Path(temp) / "data", origin, requests)
            assert all(req[1] != "/redirect-target" for req in requests)
            binary = wire.BINS / slug
            evidence[slug] = {
                "status": "passed", "commands": PINS[slug]["ordinaryModes"], "testedCases": cases,
                "fixtureExecutableSha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
                "loopbackRequests": len(requests),
            }
            print(f"{slug}: passed", flush=True)
    if args.receipt:
        args.receipt.write_text(json.dumps({
            "target": wire.TARGET,
            "scope": "Protocol 1 beta.24 JSONL fixtures with synthetic host effects and loopback APIs",
            "results": evidence,
        }, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
