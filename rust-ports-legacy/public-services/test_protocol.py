"""Exercise beta.24 JSONL with executable processes and an owned loopback HTTP server."""

from contextlib import contextmanager
import csv
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import hashlib
import json
import os
from pathlib import Path
from queue import Queue
import subprocess
import sys
import tempfile
from threading import Thread
from urllib.parse import parse_qs, urlsplit
from uuid import uuid4

ROOT = Path(__file__).resolve().parent
DEFAULT = Path(os.environ.get("TEZBAR_PORT_TEST_BIN_DIR", ROOT / "target/debug"))
QUEUE = Path(os.environ.get("TEZBAR_PORT_TEST_QUEUE", ROOT.parents[1] / "rust-ports-wave1/queue.csv"))
TOKEN = "tezbar-synthetic-bitly-token"
FX_KEY = "tezbar-synthetic-fx-key"
CG_KEY = "tezbar-synthetic-gecko-key"
CC_KEY = "tezbar-synthetic-cc-key"
LONG = "https://example.test/articles/a?x=1"
SHORT = "https://bit.ly/synthetic-test"
WEATHER = {
    "current_condition": [{
        "temp_C": "20", "temp_F": "68", "FeelsLikeC": "19", "FeelsLikeF": "66",
        "weatherDesc": [{"value": "Partly cloudy"}], "lang_fr": [{"value": "Nuageux"}],
        "humidity": "50", "winddir16Point": "NW", "windspeedKmph": "20", "windspeedMiles": "12",
    }],
    "nearest_area": [{
        "areaName": [{"value": "Quebec"}], "region": [{"value": "Quebec"}], "country": [{"value": "Canada"}],
    }],
    "weather": [{
        "date": "2026-12-05", "mintempC": "10", "maxtempC": "21", "mintempF": "50", "maxtempF": "70",
        "hourly": [{"time": "1500", "tempC": "20", "tempF": "68", "weatherDesc": [{"value": "Fair"}]}],
    }],
}


class Host:
    def __init__(self, slug, data, *, binary=None, origin=None, effects=None):
        self.manifest = json.loads((ROOT / slug / "extension.json").read_text(encoding="utf-8"))
        self.slug = slug
        self.data = data
        self.effects = effects or {}
        self.calls = []
        self.out = Queue()
        self.suffix = ".exe" if os.name == "nt" else ""
        self.bin = DEFAULT / ((binary or slug) + self.suffix)
        # Fixture programs only need the synthesized origin and platform process environment.
        self.env = dict(os.environ, TEZBAR_QA_ORIGIN=origin or "", BITLY_QA_ORIGIN=origin or "")
        self.env.pop("BITLY_QA_CERT", None)

    def __enter__(self):
        self.child = subprocess.Popen(
            [str(self.bin)], stdin=subprocess.PIPE, stdout=subprocess.PIPE, env=self.env,
        )
        Thread(target=self.capture, daemon=True).start()
        try:
            hello = self.recv()
            assert (hello["type"], hello["protocol"], hello["id"], hello["version"]) == (
                "hello", 1, self.manifest["id"], self.manifest["version"],
            ), hello
            assert self.request(
                "initialize", protocol=1, extensionId=hello["id"], packageDir=str(ROOT / self.slug),
                platform="x86_64-pc-windows-msvc" if os.name == "nt" else "aarch64-apple-darwin",
                dataDir=str(self.data), tempDir=str(self.data), reason="command",
                grantedCapabilities=self.manifest["capabilities"], hostFeatures=[],
            )["ready"]
        except BaseException:
            self.__exit__(*sys.exc_info())
            raise
        return self

    def capture(self):
        for line in self.child.stdout:
            self.out.put(line)
        self.out.put(None)

    def recv(self):
        line = self.out.get(timeout=55)
        assert line is not None, f"{self.bin.name} closed stdout"
        for credential in (TOKEN, FX_KEY, CG_KEY, CC_KEY):
            assert credential.encode() not in line, "Credential leaked to JSONL"
        return json.loads(line)

    def send(self, frame):
        self.child.stdin.write((json.dumps(frame) + "\n").encode())
        self.child.stdin.flush()

    def request(self, method, **params):
        request = f"h:{uuid4()}"
        self.send(dict(type="request", id=request, method=method, params=params))
        while True:
            frame = self.recv()
            if frame["type"] == "response":
                assert frame["id"] == request and "error" not in frame, frame
                return frame.get("result")
            if frame["type"] == "request":
                name = frame["method"]
                self.calls.append((name, frame["params"]))
                assert name in self.effects, frame
                self.send(dict(type="response", id=frame["id"], result=self.effects[name]))
            else:
                assert frame["type"] in {"event", "cancel"}, frame

    def open(self, command, session="test", preferences=None, **context):
        return self.request("session.open", sessionId=session, commandName=command,
                            preferences=preferences or {}, argumentValues={}, **context)

    def call(self, operation, session="test", **payload):
        return self.request("session.call", sessionId=session,
                            operation=f"extension:{operation}", payload=payload)

    def act(self, action, session="test", **values):
        return self.call("invoke-action", session, actionId=action,
                         formValues=values or None)

    def __exit__(self, exc_type, *_):
        try:
            if exc_type is None:
                self.request("shutdown")
                assert self.child.wait(timeout=10) == 0
        finally:
            if self.child.poll() is None:
                self.child.kill()
                self.child.wait(timeout=5)
            self.child.stdin.close()
            self.child.stdout.close()


def response(path, query, auth, body):
    quote = {"PRICE": 123, "LOW24HOUR": 100, "HIGH24HOUR": 130, "TOTALVOLUME24HTO": 1000}
    if path == "/v4/shorten" and auth == f"Bearer {TOKEN}" and body == {"long_url": LONG}:
        return 201, {"link": SHORT}
    if path == "/v4/groups/fixture-group/bitlinks" and auth == f"Bearer {TOKEN}":
        return 200, {"links": [{
            "id": "bit.ly/synthetic-test", "link": SHORT, "long_url": LONG,
            "title": query.get("query", ["default"])[0] or "Recent synthetic link",
            "created_at": "2026-01-01T00:00:00Z",
        }]}
    if path.startswith(f"/v6/{FX_KEY}/"):
        rates = {"USD": 1, "EUR": 0.9, "GBP": 0.8, "JPY": 150}
        common = {"result": "success", "base_code": "USD", "conversion_rates": rates}
        if path.endswith("/history/USD/2024/2/29"):
            return 200, {**common, "year": 2024, "month": 2, "day": 29}
        if path.endswith("/latest/USD"):
            return 200, {**common, "time_last_update_unix": 1700000000,
                         "time_next_update_unix": 4102444800,
                         "time_last_update_utc": "Tue, 14 Nov 2023 22:13:20 GMT"}
    if path in ("/api/rates", "/api/historical/rates") and query.get("api_key") == [FX_KEY]:
        return 200, {"base": "USD", "rates": {"USD": 1, "EUR": "0.9", "GBP": "0.8"}}
    if path == "/api/open/central-bank/ecb":
        return 200, {"rate_date": "2026-12-04", "rates": [
            {"base": "EUR", "quote": "USD", "value": 1.25},
            {"base": "EUR", "quote": "GBP", "value": 0.8},
        ]}
    if path == "/api/v3/ticker/24hr" and query.get("symbol") == ["BTCUSDT"]:
        return 200, {"symbol":"BTCUSDT","lastPrice":"123","lowPrice":"100","highPrice":"130"}
    if path == "/api/v5/market/ticker" and query.get("instId") == ["BTC-USDT"]:
        return 200, {"code":"0","data":[{"instId":"BTC-USDT","last":"123","low24h":"100","high24h":"130"}]}
    if path == "/products/BTC-USD/stats":
        return 200, {"last":"123","low":"100","high":"130","volume":"1"}
    if path == "/0/public/Ticker" and query.get("pair") == ["XBTUSDT"]:
        return 200, {"error":[],"result":{"XBTUSDT":{"c":["123"],"l":["100","100"],"h":["130","130"]}}}
    if path == "/api/v3/coins/markets" and auth == CG_KEY and query.get("ids") == ["bitcoin"]:
        return 200, [{"id":"bitcoin","current_price":123,"low_24h":100,"high_24h":130}]
    if path == "/data/pricemultifull" and auth == f"Apikey {CC_KEY}" and query.get("fsyms") == ["BTC"]:
        return 200, {"RAW":{"BTC":{query["tsyms"][0]:quote}}}
    if path in ("/", "/Qu%C3%A9bec", "/New%20York") and query.get("format") == ["j1"]:
        return 200, {"data": WEATHER} if path != "/" else WEATHER
    return 429 if path == "/Rate%20Limit" else 401, {"message": f"fixture rejects request {auth}"}


@contextmanager
def server():
    seen = []

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_POST(self):
            self.do_GET()

        def do_GET(self):
            request = urlsplit(self.path)
            query = parse_qs(request.query, keep_blank_values=True)
            auth = self.headers.get("Authorization", self.headers.get("x-cg-demo-api-key"))
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"]))) if self.command == "POST" else None
            seen.append((self.command, request.path, query, auth, body))
            status, payload = response(request.path, query, auth, body)
            data = json.dumps(payload).encode()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as http:
        thread = Thread(target=http.serve_forever, daemon=True)
        thread.start()
        try:
            yield f"http://127.0.0.1:{http.server_port}/", seen
        finally:
            http.shutdown()
            thread.join(timeout=5)


def action(view, title):
    return next(item["id"] for item in view["actions"] if item["title"] == title)


def conversion(view, code):
    for section in view["root"]["children"]:
        if section["type"] == "List.Section":
            for row in section["children"]:
                if row["props"]["title"] == code:
                    return row["props"]["subtitle"]
    raise AssertionError(f"Missing conversion {code}: {view.get('message')}")


def check_pins():
    pins = json.loads((ROOT / "source-pins.json").read_text(encoding="utf-8"))
    with QUEUE.open(encoding="utf-8-sig", newline="") as stream:
        rows = {row["storeId"]: row for row in csv.DictReader(stream)}
    for slug, pin in pins.items():
        row = rows[pin["storeId"]]
        assert row["lane"] == "wave4-public-services"
        assert all(row[key] == pin[key] for key in ("title", "storeUrl", "sourceCommit"))
        manifest = json.loads((ROOT / slug / "extension.json").read_text(encoding="utf-8"))
        assert manifest["id"] == pin["extensionId"] and manifest["name"] == pin["title"]
        if row["catalogNativeId"]:
            assert manifest["id"] == row["catalogNativeId"]
        upstream = json.loads((ROOT / slug / "reference/package.json").read_text(encoding="utf-8"))
        assert [(c["name"], c["mode"]) for c in upstream["commands"]] == [
            (c["name"], c["mode"]) for c in manifest["commands"]
        ]
        assert [c["name"] for c in manifest["commands"]] == pin["commands"]
        for rel, digest in pin["referenceSha256"].items():
            assert hashlib.sha256((ROOT / slug / rel).read_bytes()).hexdigest() == digest
        for pref in manifest["preferences"]:
            if pref["name"] in {"api_key", "accessToken", "cryptoCompareApiKey", "coinGeckoApiKey"}:
                assert pref["type"] == "password" and "default" not in pref
    return pins


def test_currency(data, origin, seen):
    with Host("currency-exchange", data, binary="currency-qa-fixture", origin=origin,
              effects={"host.clipboard.write": {"ok": True}, "host.shell.open": {"ok": True}}) as host:
        view = host.open("index", preferences={"api_key": FX_KEY}, searchText="2+3 in EUR")
        assert conversion(view, "EUR") == "€4.5"
        copy = action(view, "Copy to Clipboard")
        host.act(copy)
        assert host.calls == [("host.clipboard.write", {"text": "4.5"})], host.calls
        assert host.act(copy)["mode"] == "unchanged"
        view = host.call("search-text-changed", searchText="10 in GBP at 2024/02/29")
        assert conversion(view, "GBP") == "£8"
        denied = host.open("index", "denied", {"api_key":"invalid-fixture-fx-key"}, searchText="5 in EUR")
        assert "Invalid API Key" in json.dumps(denied) and "invalid-fixture-fx-key" not in json.dumps(denied)
        uni = host.open("index", "uni", {"provider":"unirate","api_key":FX_KEY}, searchText="5 in EUR")
        assert conversion(uni, "EUR") == "€4.5"
        uni = host.call("search-text-changed", "uni", searchText="10 in GBP at 2024/02/29")
        assert conversion(uni, "GBP") == "£8"
        ecb = host.open("index", "ecb", {"provider":"allratestoday"}, searchText="10 in GBP")
        assert conversion(ecb, "GBP") == "£6.4"
        host.act(action(ecb, "Open AllRatesToday"), "ecb")
        assert host.calls[-1][1]["target"].startswith("https://allratestoday.com/")
        size = len(seen)
        ecb = host.call("search-text-changed", "ecb", searchText="10 in GBP at 2024/02/29")
        assert "current rates only" in json.dumps(ecb) and len(seen) == size


def test_bitly(data, origin, seen):
    with Host("bitly-url-shortener", data, binary="bitly-qa-fixture", origin=origin, effects={
        "host.selection.read": "", "host.clipboard.read": LONG,
        "host.clipboard.write": {"ok": True}, "host.clipboard.pasteText": {"ok": True},
        "host.shell.open": {"ok": True},
    }) as host:
        view = host.open("index", preferences={"accessToken": TOKEN, "pasteAfterShortening": True})
        assert view["mode"] == "no-view", view
        assert host.calls == [
            ("host.selection.read", {}), ("host.clipboard.read", {}),
            ("host.clipboard.write", {"text":SHORT}), ("host.clipboard.pasteText", {"text":SHORT}),
        ], host.calls
        host.effects["host.selection.read"] = LONG
        requests = len(seen)
        host.open("index", "reopen", {"accessToken":TOKEN})
        assert len(seen) == requests
        assert host.calls[-2:] == [("host.selection.read", {}), ("host.clipboard.write", {"text":SHORT})]
        prefs = {"accessToken": TOKEN, "group_guid":"fixture-group"}
        view = host.open("list-links", "list", prefs)
        assert "Recent synthetic link" in json.dumps(view)
        view = host.call("search-text-changed", "list", searchText="hello & goodbye")
        assert "hello & goodbye" in json.dumps(view)
        assert seen[-1][2] == {"query":["hello & goodbye"]}
        view = host.open("list-links", "denied", {"accessToken": "invalid-fixture-token","group_guid":"fixture-group"})
        assert "revoked" in json.dumps(view) and "invalid-fixture-token" not in json.dumps(view)


def test_weather(data, origin, seen):
    with Host("weather", data, binary="weather-qa-fixture", origin=origin,
              effects={"host.window.launchCommand":{"status":"accepted"}}) as host:
        prefs = {"unitsystem":"imperial","clockformat":"24h","language":"fr","menutemperature":"feelslike"}
        view = host.open("index", preferences=prefs, searchText="Québec")
        data = json.dumps(view, ensure_ascii=False)
        assert "68°F" in data and "Nuageux" in data and "12 mph" in data
        assert seen[-1][1] == "/Qu%C3%A9bec"
        assert seen[-1][2] == {"format":["j1"],"lang":["fr"]}
        view = host.act("day:0")
        assert "15:00" in json.dumps(view)
        view = host.call("search-text-changed", searchText="New York")
        assert "Current" in json.dumps(view) or "Canada" in json.dumps(view)
        assert seen[-1][1] == "/New%20York"
        view = host.call("search-text-changed", searchText="Rate Limit")
        assert "rate limit" in json.dumps(view)
        view = host.open("menubar", "menu", prefs)
        assert (view["root"]["props"]["title"], view["refreshMs"]) == ("66°F", 1800000)
        host.act("day:0", "menu")
        assert host.calls[-1][1] == {"commandName":"index","launchContext":{"date":"2026-12-05"}}
        assert host.call("refresh-session", "menu")["root"]["type"] == "MenuBarExtra"


def test_crypto(data, origin, seen):
    with Host("crypto-price", data, binary="crypto-price-qa-fixture", origin=origin,
              effects={"host.settings.open": {"ok": True}}) as host:
        for source, unit, path, extras in [
            ("Binance","USDT","/api/v3/ticker/24hr",{}),
            ("OKX","USDT","/api/v5/market/ticker",{}),
            ("Coinbase","USD","/products/BTC-USD/stats",{}),
            ("Kraken","USDT","/0/public/Ticker",{}),
            ("CoinGecko","EUR","/api/v3/coins/markets",{"coinGeckoApiKey":CG_KEY,"currency":"EUR"}),
            ("CryptoCompare","GBP","/data/pricemultifull",{"cryptoCompareApiKey":CC_KEY,"currency":"GBP"}),
        ]:
            view = host.open("menu-bar", source, {
                "source":source, "coins":"BTC", "style":"down24h-price-up24h", **extras,
            })
            assert f"123.00 {unit}" in view["root"]["props"]["title"], view
            assert "23.00" in view["root"]["props"]["title"]
            assert f"Source: {source}" in json.dumps(view) and seen[-1][1] == path
            assert view["refreshMs"] == 60000
        view = host.open("menu-bar", "fallback", {
            "source":"CoinGecko","coins":"BTC","coinGeckoApiKey":"invalid-fixture-cg-key",
        })
        assert "Source: Binance" in json.dumps(view)
        assert [request[1] for request in seen[-2:]] == ["/api/v3/coins/markets", "/api/v3/ticker/24hr"]
        host.act("settings", "fallback")
        assert host.calls[-1][0] == "host.settings.open"


def main():
    pins = check_pins()
    with tempfile.TemporaryDirectory(prefix="tezbar-public-services-") as folder, server() as (origin, seen):
        data = Path(folder)
        for slug in pins:
            target = data / slug
            target.mkdir()
            with Host(slug, target, origin=origin) as host:
                if slug in ("currency-exchange", "bitly-url-shortener"):
                    host.open("index")
                elif slug == "weather":
                    assert "Enter a city" in json.dumps(host.open("index", searchText="../rejected"))
            assert not seen, "Production smoke unexpectedly used the test server"
        for slug, test in [("currency-exchange",test_currency),("bitly-url-shortener",test_bitly),
                           ("weather",test_weather),("crypto-price",test_crypto)]:
            test(data / slug, origin, seen)
            print(f"{slug}: production handshake and loopback JSONL passed", flush=True)


if __name__ == "__main__":
    main()
