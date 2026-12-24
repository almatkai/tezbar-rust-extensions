"""Drive f1-standings, google-trends, and material-icons binaries over Tezbar protocol 1."""
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import io
import json
import os
from pathlib import Path
from queue import Queue
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Thread
from urllib.parse import parse_qs, urlsplit
from uuid import uuid4
from zipfile import ZIP_DEFLATED, ZipFile

ROOT = Path(__file__).resolve().parents[1]
BINS = Path(sys.argv[1]).resolve() if len(sys.argv) > 1 and not sys.argv[1].startswith("--") else (
    ROOT / "target/release"
)
TARGET = "x86_64-pc-windows-msvc" if os.name == "nt" else "aarch64-apple-darwin"
PINS = json.loads((ROOT / "source-pins.json").read_text(encoding="utf-8"))


def manifest(slug):
    return json.loads((ROOT / slug / "extension.json").read_text(encoding="utf-8"))


def make_png_zip(tag: bytes) -> bytes:
    buf = io.BytesIO()
    with ZipFile(buf, "w", ZIP_DEFLATED) as zf:
        zf.writestr("1x/baseline_home_black_24dp.png", b"\x89PNG\r\n\x1a\n1x-" + tag)
        zf.writestr("2x/baseline_home_black_24dp.png", b"\x89PNG\r\n\x1a\n2x-" + tag)
    return buf.getvalue()


SVG_HOME = (
    '<svg xmlns="http://www.w3.org/2000/svg" height="24" viewBox="0 0 24 24" width="24">'
    '<path d="M0 0h24v24H0z" fill="none"/>'
    '<path d="M10 20v-6h4v6h5v-8h3L12 3 2 12h3v8z"/></svg>'
)
SVG_HOME_OUTLINED = (
    '<svg xmlns="http://www.w3.org/2000/svg" height="24" viewBox="0 0 24 24" width="24">'
    '<path d="M0 0h24v24H0V0z" fill="none"/>'
    '<path d="M12 5.69l5 4.5V18h-2v-6H9v6H7v-7.81l5-4.5M12 3L2 12h3v8h6v-6h2v6h6v-8h3L12 3z"/></svg>'
)


class Process:
    def __init__(self, slug, data, origin=None, effects=None, **environment):
        self.slug = slug
        self.data = data
        self.data.mkdir(parents=True, exist_ok=True)
        self.manifest = manifest(slug)
        self.effects = effects or {}
        self.calls = []
        self.frames = Queue()
        suffix = ".exe" if os.name == "nt" else ""
        self.executable = BINS / (slug + suffix)
        self.env = dict(os.environ)
        if origin is not None:
            self.env["TEZBAR_PUBLIC_REFERENCE_FIXTURE_ORIGIN"] = origin
        else:
            self.env.pop("TEZBAR_PUBLIC_REFERENCE_FIXTURE_ORIGIN", None)
        self.env.update(environment)

    def __enter__(self):
        self.pipe = subprocess.Popen(
            [str(self.executable)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            env=self.env,
        )

        def read():
            try:
                for line in self.pipe.stdout:
                    self.frames.put(json.loads(line))
            except Exception as error:
                self.frames.put(error)
            finally:
                self.frames.put(EOFError(self.slug))

        Thread(target=read, daemon=True).start()
        try:
            hello = self.frame()
            assert hello["type"] == "hello" and hello["protocol"] == 1, hello
            assert hello["id"] == self.manifest["id"], hello
            assert hello["version"] == self.manifest["version"], hello
            assert self.request(
                "initialize",
                protocol=1,
                extensionId=hello["id"],
                packageDir=str(ROOT / self.slug),
                dataDir=str(self.data),
                tempDir=str(self.data),
                platform=TARGET,
                reason="command",
                grantedCapabilities=self.manifest["capabilities"],
            )["ready"]
            return self
        except BaseException:
            self.__exit__(*sys.exc_info())
            raise

    def __exit__(self, exc_type, *_):
        try:
            if exc_type is None:
                self.request("shutdown")
                assert self.pipe.wait(timeout=10) == 0
        finally:
            if self.pipe.poll() is None:
                self.pipe.kill()
                self.pipe.wait(timeout=5)
            self.pipe.stdin.close()
            self.pipe.stdout.close()

    def frame(self):
        value = self.frames.get(timeout=25)
        if isinstance(value, Exception):
            raise value
        return value

    def send(self, value):
        self.pipe.stdin.write((json.dumps(value) + "\n").encode("utf-8"))
        self.pipe.stdin.flush()

    def request(self, method, *, error=None, **params):
        request_id = f"h:{uuid4()}"
        self.send(dict(type="request", id=request_id, method=method, params=params))
        while True:
            frame = self.frame()
            if frame["type"] == "request":
                host_method = frame["method"]
                assert host_method in self.effects, frame
                assert (
                    host_method in self.manifest["capabilities"]
                    or host_method.removeprefix("host.") in self.manifest["capabilities"]
                ), frame
                self.calls.append((host_method, frame["params"]))
                result = self.effects[host_method](frame["params"])
                if isinstance(result, Exception):
                    self.send(
                        dict(
                            type="response",
                            id=frame["id"],
                            error={"code": "host-error", "message": str(result)},
                        )
                    )
                else:
                    self.send(dict(type="response", id=frame["id"], result=result))
            elif frame["type"] == "response":
                assert frame["id"] == request_id, frame
                if error:
                    assert error in frame["error"]["message"], frame
                    return None
                assert "error" not in frame, frame
                return frame["result"]
            else:
                assert frame["type"] in ("event", "cancel"), frame

    def open(self, session, command, *, preferences=None, arguments=None, launch=None, error=None):
        return self.request(
            "session.open",
            sessionId=session,
            commandName=command,
            argumentValues=arguments or {},
            preferences=preferences or {},
            launchContext=launch or {},
            error=error,
        )

    def call(self, session, operation, *, error=None, **payload):
        return self.request(
            "session.call",
            sessionId=session,
            operation="extension:" + operation,
            payload=payload,
            error=error,
        )

    def act(self, session, action_id, *, error=None, **values):
        return self.call(session, "invoke-action", actionId=action_id, formValues=values, error=error)

    def search(self, session, text):
        return self.call(session, "search-text-changed", searchText=text)

    def dispose(self, session):
        self.request("session.dispose", sessionId=session)


def rows(view):
    def walk(node):
        if node["type"] in ("List.Item", "Grid.Item"):
            yield node["props"]
        for child in node.get("children", []):
            yield from walk(child)
    return list(walk(view["root"]))


def titles(view):
    return [row["title"] for row in rows(view)]


def action(view, title, row_title=None):
    options = view["actions"]
    if row_title is not None:
        item = next(item for item in rows(view) if item["title"] == row_title)
        options = [a for a in options if a["id"] in item["actionIds"]]
    return next(a["id"] for a in options if a["title"] == title)


def dropdown(view):
    return view["root"]["props"]["searchBarAccessory"]["props"]["actionId"]


@contextmanager
def fixture_server():
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def send_payload(self, status, content_type, body):
            if isinstance(body, str):
                body = body.encode("utf-8")
            self.send_response(status)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self):
            parts = urlsplit(self.path)
            path = parts.path
            qs = parse_qs(parts.query)

            if path == "/ergast/f1/seasons/":
                return self.send_payload(
                    200,
                    "application/json",
                    json.dumps({
                        "MRData": {
                            "SeasonTable": {
                                "Seasons": [{"season": "2024"}, {"season": "2025"}, {"season": "2026"}]
                            }
                        }
                    }),
                )
            if path == "/ergast/f1/current/driverstandings/":
                return self.send_payload(
                    200,
                    "application/json",
                    json.dumps({
                        "MRData": {
                            "StandingsTable": {
                                "StandingsLists": [{
                                    "season": "2026",
                                    "round": "1",
                                    "DriverStandings": [
                                        {
                                            "position": "1",
                                            "points": "25",
                                            "wins": "1",
                                            "Driver": {
                                                "givenName": "George",
                                                "familyName": "Russell",
                                                "code": "RUS",
                                                "nationality": "British",
                                                "url": "https://en.wikipedia.org/wiki/George_Russell_(racing_driver)",
                                            },
                                            "Constructors": [{
                                                "name": "Mercedes",
                                                "url": "https://en.wikipedia.org/wiki/Mercedes-Benz_in_Formula_One",
                                            }],
                                        },
                                        {
                                            "position": "2",
                                            "points": "18",
                                            "wins": "0",
                                            "Driver": {
                                                "givenName": "Lando",
                                                "familyName": "Norris",
                                                "code": "NOR",
                                                "nationality": "British",
                                                "url": "https://en.wikipedia.org/wiki/Lando_Norris",
                                            },
                                            "Constructors": [{
                                                "name": "McLaren",
                                                "url": "https://en.wikipedia.org/wiki/McLaren",
                                            }],
                                        },
                                    ],
                                }]
                            }
                        }
                    }),
                )
            if path == "/ergast/f1/2024/driverstandings/":
                return self.send_payload(
                    200,
                    "application/json",
                    json.dumps({
                        "MRData": {
                            "StandingsTable": {
                                "StandingsLists": [{
                                    "season": "2024",
                                    "round": "24",
                                    "DriverStandings": [{
                                        "position": "1",
                                        "points": "437",
                                        "wins": "9",
                                        "Driver": {
                                            "givenName": "Max",
                                            "familyName": "Verstappen",
                                            "code": "VER",
                                            "nationality": "Dutch",
                                            "url": "https://en.wikipedia.org/wiki/Max_Verstappen",
                                        },
                                        "Constructors": [{"name": "Red Bull"}],
                                    }],
                                }]
                            }
                        }
                    }),
                )
            if path == "/ergast/f1/current/constructorstandings/":
                return self.send_payload(
                    200,
                    "application/json",
                    json.dumps({
                        "MRData": {
                            "StandingsTable": {
                                "StandingsLists": [{
                                    "season": "2026",
                                    "round": "1",
                                    "ConstructorStandings": [{
                                        "position": "1",
                                        "points": "43",
                                        "wins": "1",
                                        "Constructor": {
                                            "name": "Mercedes",
                                            "nationality": "German",
                                            "url": "https://en.wikipedia.org/wiki/Mercedes-Benz_in_Formula_One",
                                        },
                                    }],
                                }]
                            }
                        }
                    }),
                )
            if path == "/ergast/f1/current/races/":
                return self.send_payload(
                    200,
                    "application/json",
                    json.dumps({
                        "MRData": {
                            "RaceTable": {
                                "Races": [{
                                    "season": "2026",
                                    "round": "1",
                                    "raceName": "Australian Grand Prix",
                                    "date": "2026-03-08",
                                    "time": "04:00:00Z",
                                    "url": "https://en.wikipedia.org/wiki/2026_Australian_Grand_Prix",
                                    "Circuit": {
                                        "circuitName": "Albert Park Grand Prix Circuit",
                                        "url": "https://en.wikipedia.org/wiki/Albert_Park_Circuit",
                                        "Location": {"locality": "Melbourne", "country": "Australia"},
                                    },
                                }]
                            }
                        }
                    }),
                )
            if path == "/ergast/f1/2026/1/results/":
                return self.send_payload(
                    200,
                    "application/json",
                    json.dumps({
                        "MRData": {
                            "RaceTable": {
                                "Races": [{
                                    "season": "2026",
                                    "raceName": "Australian Grand Prix",
                                    "Results": [{
                                        "positionText": "1",
                                        "points": "25",
                                        "Driver": {"givenName": "George", "familyName": "Russell"},
                                        "Constructor": {"name": "Mercedes"},
                                        "Time": {"time": "1:23:06.801"},
                                    }],
                                }]
                            }
                        }
                    }),
                )
            if path == "/ergast/f1/2026/1/qualifying/":
                return self.send_payload(
                    200,
                    "application/json",
                    json.dumps({
                        "MRData": {
                            "RaceTable": {
                                "Races": [{
                                    "season": "2026",
                                    "raceName": "Australian Grand Prix",
                                    "QualifyingResults": [{
                                        "position": "1",
                                        "Driver": {"givenName": "George", "familyName": "Russell"},
                                        "Constructor": {"name": "Mercedes"},
                                        "Q1": "1:19.507",
                                        "Q2": "1:18.934",
                                        "Q3": "1:18.518",
                                    }],
                                }]
                            }
                        }
                    }),
                )
            if path == "/trending/rss":
                geo = qs.get("geo", ["US"])[0]
                if geo == "JP":
                    rss = """<?xml version="1.0" encoding="UTF-8"?>
<rss xmlns:ht="https://trends.google.com/trending/rss" version="2.0">
  <channel><title>Daily Search Trends</title>
    <item>
      <title>Japan Trend</title>
      <ht:approx_traffic>5000+</ht:approx_traffic>
      <pubDate>Sun, 6 Dec 2026 08:00:00 -0800</pubDate>
      <ht:news_item>
        <ht:news_item_title>Tokyo Story</ht:news_item_title>
        <ht:news_item_url>https://example.jp/tokyo</ht:news_item_url>
        <ht:news_item_source>JP News</ht:news_item_source>
      </ht:news_item>
    </item>
  </channel>
</rss>"""
                else:
                    rss = """<?xml version="1.0" encoding="UTF-8"?>
<rss xmlns:ht="https://trends.google.com/trending/rss" version="2.0">
  <channel><title>Daily Search Trends</title>
    <item>
      <title>Older Trend</title>
      <ht:approx_traffic>1000+</ht:approx_traffic>
      <pubDate>Sun, 6 Dec 2026 05:00:00 -0800</pubDate>
      <ht:news_item>
        <ht:news_item_title>Older Story</ht:news_item_title>
        <ht:news_item_url>https://example.com/older</ht:news_item_url>
        <ht:news_item_source>Example Daily</ht:news_item_source>
      </ht:news_item>
    </item>
    <item>
      <title>Newer Trend</title>
      <ht:approx_traffic>20000+</ht:approx_traffic>
      <pubDate>Sun, 6 Dec 2026 10:00:00 -0800</pubDate>
      <ht:news_item>
        <ht:news_item_title>Breaking Story</ht:news_item_title>
        <ht:news_item_url>https://example.com/newer</ht:news_item_url>
        <ht:news_item_source>Wire</ht:news_item_source>
      </ht:news_item>
    </item>
  </channel>
</rss>"""
                return self.send_payload(200, "application/rss+xml", rss)

            if path.startswith("/s/i/") and path.endswith("/24px.svg"):
                svg = SVG_HOME_OUTLINED if "/materialiconsoutlined/" in path else SVG_HOME
                return self.send_payload(200, "image/svg+xml", svg)
            if path.startswith("/s/i/") and path.endswith("/black-24dp.zip"):
                return self.send_payload(200, "application/zip", make_png_zip(b"24dp"))
            if path.startswith("/s/i/") and path.endswith("/black-48dp.zip"):
                return self.send_payload(200, "application/zip", make_png_zip(b"48dp"))

            self.send_payload(404, "text/plain", "not found")

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    thread = Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield f"http://127.0.0.1:{server.server_port}"
    finally:
        server.shutdown()
        server.server_close()


def check_pins_and_manifests():
    expected_rows = {"f1-standings": 306, "google-trends": 359, "material-icons": 363}
    for slug, row in expected_rows.items():
        pin = PINS["extensions"][slug]
        assert pin["waveRow"] == row, (slug, pin)
        m = manifest(slug)
        upstream = json.loads((ROOT / slug / "reference/store-manifest.json").read_bytes())
        assert m["id"] == pin["nativeId"], m
        assert {c["name"]: c["mode"] for c in upstream["commands"]} == pin["ordinaryCommands"], upstream
        assert {c["name"]: c["mode"] for c in m["commands"]} == pin["ordinaryCommands"], m
        assert (ROOT / slug / m["icon"]).is_file(), (slug, m["icon"])
        assert (ROOT / slug / "licenses/RAYCAST-LICENSE").is_file(), slug
    assert (ROOT / "material-icons/licenses/GOOGLE-APACHE-2.0").is_file()


def test_f1(root: Path, origin: str):
    effects = {
        "host.shell.open": lambda _p: {"ok": True},
        "host.clipboard.write": lambda _p: {"ok": True},
    }
    with Process("f1-standings", root / "f1", origin, effects) as proc:
        view = proc.open("s1", "driver")
        assert titles(view) == ["1. George Russell (RUS)", "2. Lando Norris (NOR)"]
        filtered = proc.search("s1", "norris")
        assert titles(filtered) == ["2. Lando Norris (NOR)"]
        switched = proc.act("s1", dropdown(filtered), value="2024")
        assert not titles(switched), switched
        switched = proc.search("s1", "")
        assert titles(switched) == ["1. Max Verstappen (VER)"], switched
        proc.act("s1", action(switched, "Copy Driver Name", "1. Max Verstappen (VER)"))
        proc.act("s1", action(switched, "Open Driver Profile", "1. Max Verstappen (VER)"))
        proc.dispose("s1")

        c_view = proc.open("s2", "constructor")
        assert titles(c_view) == ["1. Mercedes"]
        proc.dispose("s2")

        s_view = proc.open("s3", "schedule", preferences={"dateFormat": "dd.MM.yyyy", "timeFormat": "h:mm a"})
        s_rows = rows(s_view)
        assert s_rows[0]["title"] == "R1 · Australian Grand Prix"
        assert s_rows[0]["accessories"][0]["text"] == "08.03.2026 · 4:00 AM UTC"
        res_view = proc.act("s3", action(s_view, "View Race Results", "R1 · Australian Grand Prix"))
        assert titles(res_view) == ["1. George Russell"]
        back_view = proc.act("s3", res_view["root"]["props"]["backActionId"])
        assert titles(back_view) == ["R1 · Australian Grand Prix"]
        qual_view = proc.act("s3", action(back_view, "View Qualifying Results", "R1 · Australian Grand Prix"))
        assert rows(qual_view)[0]["accessories"][0]["text"] == "Q3 1:18.518 · Q2 1:18.934 · Q1 1:19.507"
        proc.dispose("s3")

        assert ("host.clipboard.write", {"text": "Max Verstappen"}) in proc.calls
        assert ("host.shell.open", {"target": "https://en.wikipedia.org/wiki/Max_Verstappen"}) in proc.calls


def test_trends(root: Path, origin: str):
    effects = {
        "host.shell.open": lambda _p: {"ok": True},
        "host.clipboard.write": lambda _p: {"ok": True},
    }
    with Process("google-trends", root / "trends", origin, effects) as proc:
        daily = proc.open("s1", "daily", preferences={"country": "US", "lang": "fr"})
        assert titles(daily) == ["Older Trend", "Newer Trend"]
        detail = proc.act("s1", action(daily, "View Trend & News", "Newer Trend"))
        assert detail["root"]["type"] == "Detail"
        assert "Breaking Story" in detail["root"]["props"]["markdown"]
        proc.act("s1", action(detail, "Open in Google Trends"))
        proc.act("s1", action(detail, "Copy Query"))
        back = proc.act("s1", detail["root"]["props"]["backActionId"])
        jp = proc.act("s1", dropdown(back), value="JP")
        assert titles(jp) == ["Japan Trend"]
        proc.dispose("s1")

        rt = proc.open("s2", "realtime", preferences={"country": "US", "lang": "en"})
        assert titles(rt) == ["Newer Trend", "Older Trend"]
        proc.act("s2", action(rt, "Open Top News Article", "Newer Trend"))
        proc.dispose("s2")

        assert any(
            m == "host.shell.open" and "hl=fr" in p["target"]
            for m, p in proc.calls
        )
        assert ("host.clipboard.write", {"text": "Newer Trend"}) in proc.calls
        assert ("host.shell.open", {"target": "https://example.com/newer"}) in proc.calls


def test_icons(root: Path, origin: str):
    effects = {
        "host.shell.open": lambda _p: {"ok": True},
        "host.shell.reveal": lambda _p: {"ok": True},
        "host.clipboard.write": lambda _p: {"ok": True},
    }
    with Process("material-icons", root / "icons", origin, effects) as proc:
        view = proc.open("s1", "index", preferences={"view": "grid"})
        assert view["root"]["type"] == "Grid"
        searched = proc.search("s1", "home")
        home = next(r for r in rows(searched) if r["title"] == "home")
        assert home["content"]["value"]["source"].startswith("data:image/svg+xml;base64,")

        outlined = proc.act("s1", dropdown(searched), value="materialiconsoutlined")
        assert outlined["root"]["type"] == "Grid"
        list_view = proc.act("s1", action(outlined, "Switch to List View", "home"))
        assert list_view["root"]["type"] == "List"

        proc.act("s1", action(list_view, "Copy SVG", "home"))
        dl_svg = proc.act("s1", action(list_view, "Download SVG", "home"))
        assert dl_svg["effects"][0]["title"] == "Downloaded SVG"
        dl_png = proc.act("s1", action(list_view, "Download PNG (24dp)", "home"))
        assert dl_png["effects"][0]["title"] == "Downloaded 24dp PNG"
        dl_png_48 = proc.act("s1", action(list_view, "Download PNG (48dp)", "home"))
        assert dl_png_48["effects"][0]["title"] == "Downloaded 48dp PNG"

        downloads = root / "icons/downloads"
        original = downloads / "home-material-icons-outlined-24px.svg"
        original.write_text("existing content", encoding="utf-8")
        proc.act("s1", action(list_view, "Download SVG", "home"))
        assert original.read_text(encoding="utf-8") == "existing content"
        assert b"<svg " in (downloads / "home-material-icons-outlined-24px-2.svg").read_bytes()

        for n in range(3, 100):
            (downloads / f"home-material-icons-outlined-24px-{n}.svg").touch()
        proc.act(
            "s1", action(list_view, "Download SVG", "home"),
            error="All download filenames for this icon are already in use",
        )
        assert original.read_text(encoding="utf-8") == "existing content"

        detail = proc.act("s1", action(list_view, "Preview & Details", "home"))
        assert detail["root"]["type"] == "Detail"
        assert "<svg " in detail["root"]["props"]["markdown"]
        proc.dispose("s1")

        png_files = list(downloads.glob("home-material-icons-outlined-24dp*.png"))
        assert len(png_files) == 1 and png_files[0].read_bytes().startswith(b"\x89PNG\r\n\x1a\n2x-24dp")
        assert (downloads / "home-material-icons-outlined-48dp.png").read_bytes().startswith(
            b"\x89PNG\r\n\x1a\n2x-48dp"
        )
        assert any(m == "host.clipboard.write" and "fill=\"currentColor\"" in p["text"] for m, p in proc.calls)
        assert sum(1 for m, _ in proc.calls if m == "host.shell.reveal") == 4


def live_smoke(root: Path):
    effects = {
        "host.shell.open": lambda _p: {"ok": True},
        "host.shell.reveal": lambda _p: {"ok": True},
        "host.clipboard.write": lambda _p: {"ok": True},
    }
    with Process("f1-standings", root / "live-f1", None, effects) as proc:
        for command in ("driver", "constructor", "schedule"):
            view = proc.open(command, command)
            assert rows(view), view
            print(f"live F1 {command}: {len(rows(view))} rows")
            proc.dispose(command)
    with Process("google-trends", root / "live-trends", None, effects) as proc:
        for command in ("daily", "realtime"):
            view = proc.open(command, command, preferences={"country": "US", "lang": "en"})
            assert rows(view), view
            print(f"live Google Trends {command} (US): {len(rows(view))} rows")
            proc.dispose(command)
    with Process("material-icons", root / "live-icons", None, effects) as proc:
        proc.open("live-mi", "index", preferences={"view": "grid"})
        s = proc.search("live-mi", "home")
        home = next(r for r in rows(s) if r["title"] == "home")
        assert home["content"]["value"]["source"].startswith("data:image/svg+xml;base64,")
        proc.dispose("live-mi")
    print("live-smoke passed")


def main():
    check_pins_and_manifests()
    with TemporaryDirectory(prefix="tezbar-public-ref-test-") as folder:
        root = Path(folder)
        live_only = "--live-only" in sys.argv[1:]
        if not live_only:
            with fixture_server() as origin:
                test_f1(root, origin)
                test_trends(root, origin)
                test_icons(root, origin)
                print("protocol-fixtures passed")
        if live_only or "--live" in sys.argv[1:]:
            live_smoke(root)


if __name__ == "__main__":
    main()
