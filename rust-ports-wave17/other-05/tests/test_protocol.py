"""Protocol tests for the other-05 lane. Run through tools/remote.py.

Every request goes to a local server and every link, copy, picture and question to this file, so
nothing here can reach an account, a browser or the clipboard. The dictionary and the devices are
small made-up ones.
"""
import base64
from contextlib import contextmanager
from datetime import datetime, timedelta, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import io
import json
from pathlib import Path
import sys
from threading import Event, Thread
import time
from urllib.parse import parse_qsl, unquote
import zipfile

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
DOWN = (503, "<h1>down</h1>")
PNG = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=="


# ---- Helpers, most of them from the accepted lane web-02

class Site:
    """Canned answers by "METHOD host/path". An answer is JSON data, a finished (status, body), or
    a function of (query, body, headers) that returns one of these."""

    def __init__(self, table=None):
        self.table, self.down, self.calls = table or {}, None, []

    def __call__(self, method, host, path, query, headers, body):
        key = f"{method} {host}{unquote(path)}"
        query = dict(parse_qsl(query, keep_blank_values=True))
        headers = {name.lower(): value for name, value in headers.items()}
        sent = json.loads(body) if body else None
        self.calls.append((key, query, sent, headers))
        if self.down:
            return self.down
        answer = self.table.get(key)
        if callable(answer):
            answer = answer(query, sent, headers)
        if answer is None:
            return 404, {"message": f"no {key}"}
        return answer if isinstance(answer, tuple) else (200, answer)

    def sent(self, part):
        return [call for call in self.calls if part in call[0]]


@contextmanager
def drive(data, slug, site=None, secrets=(), origin=None, **effects):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret may
    be in a view, a host call or a file."""
    say = {"response": 1}
    host = {name: True for name in ["host.shell.open", "host.clipboard.write", "host.clipboard.writeImage", "host.settings.open", "host.tray.set", "host.tray.remove"]}
    host |= {"host.background.retain": {"retained": True}, "host.background.release": {"retained": False}, "host.dialog.confirm": lambda _: dict(say)}
    host |= {"host." + name.replace("_", "."): effect for name, effect in effects.items()}
    with web(site or Site()) as (local, _), Port(BINS, LANE, slug, data, host, origin or local) as port:
        replies, inner = [], port.request

        def request(method, **params):
            reply = inner(method, **params)
            replies.append(reply)
            if isinstance(reply, dict) and "root" in reply:
                port.now[params.get("sessionId")] = reply
            return reply
        port.say, port.request, port.now = say, request, {}
        yield port
        shown = json.dumps([replies, port.calls], ensure_ascii=False)
        for secret in secrets:
            assert secret not in shown, f"{secret} was shown"
    for file in Path(data).rglob("*"):
        for secret in secrets if file.is_file() else ():
            assert secret.encode() not in file.read_bytes(), f"{secret} is readable in {file.name}"


def row(view, title):
    found = [i for i in items(view) if i["title"] == title]
    assert found, f"No row {title!r} in {titles(view)}"
    return found[0]


def press(port, session, title, at=None, **values):
    """Presses an action of the row `at`, or any of the screen, in what the user sees now."""
    view = port.now[session]
    return port.act(session, action(view, title, at and row(view, at)), **values)


def buttons(view, at=None):
    ids = row(view, at)["actionIds"] if at else view["root"]["props"]["actionIds"]
    return [next(a["title"] for a in view["actions"] if a["id"] == key) for key in ids]


def dropdown(view):
    return next(n for n in nodes(view["root"]) if n["type"] == "List.Dropdown")


def choices(view):
    return [n["props"]["title"] for n in dropdown(view)["children"]]


def choose(port, session, value):
    return port.act(session, dropdown(port.now[session])["props"]["actionId"], value=value)


def back(port, session):
    return port.act(session, port.now[session]["root"]["props"]["backActionId"])


def more(port, session, error=None):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={}, error=error)


def notice(reply):
    return " ".join([*[e.get("title") or "" for e in reply.get("effects") or []], reply.get("message") or ""]).strip()


def extras(view, title):
    return [extra["text"] for extra in row(view, title).get("accessories") or []]


def part(view, title=None):
    root = view["root"]
    return next(n for n in nodes(root) if n["type"] == "List.Item" and n["props"]["title"] == title) if title else root


def beside(view, title):
    return next(n["props"]["markdown"] for n in nodes(part(view, title)) if n["type"] == "List.Item.Detail").replace("\\", "")


def facts(view, title=None):
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(part(view, title)) if n["type"].endswith("Metadata.Label")}


def sections(view):
    return {n["props"]["title"]: [c["props"]["title"] for c in n["children"]] for n in nodes(view["root"]) if n["type"] == "List.Section"}


def says(view):
    """The text of an empty list or of a Detail."""
    root = view["root"]
    if root["type"] == "Detail":
        return root["props"]["markdown"].replace("\\", "")
    return " ".join(f"{e['title']} {e['description']}" for e in items(view, "List.EmptyView"))


def fields(view):
    assert view["root"]["type"] == "Form", view["root"]["type"]
    return {n["props"]["id"]: n["props"] for n in nodes(view["root"]) if n["props"].get("id")}


def submit(port, session, label, /, error=None, **typed):
    """Presses a button of a form as the app does: only a submit sends what is in the fields."""
    view = port.now[session]
    button = next(a for a in view["actions"] if a["title"] == label)
    assert button["kind"] == "submit-form", f"{label} would not send the form"
    values = {key: props.get("value", props.get("defaultValue", "")) for key, props in fields(view).items()}
    for name, value in typed.items():
        values[next(key for key in values if key.split("-")[0] == name)] = value
    return port.act(session, button["id"], error=error, **values)


def told(port, method):
    return [params for name, params in port.calls if name == method]


def opened(port):
    return [params.get("target") or params["url"] for params in told(port, "host.shell.open")]


def copied(port):
    return told(port, "host.clipboard.write")[-1]["text"]


def until(port, done):
    """Serves the background work of the extension until `done`."""
    while not done():
        frame = port._frame(20)
        if frame["type"] == "request":
            port._serve(frame)


def settle(port, session, busy, seconds=30):
    """Redraws as the app does after `invalidate`, until `busy` is no longer so."""
    end = time.monotonic() + seconds
    while busy(port.now[session]):
        assert time.monotonic() < end, f"Never over: {json.dumps(port.now[session])[:1500]}"
        time.sleep(0.05)
        port.refresh(session)
    return port.now[session]


BROKEN = [(DOWN, "HTTP 503"), ((200, "no json"), "cannot read"), ((200, "[" * 100_000), "cannot read"), ((200, "7"), "cannot read"), ((404, "[]"), "404"), ((429, {}), "limits")]


def recovers(port, site, command, **options):
    """Opens a command while its service is broken in several ways, then again when it works."""
    session = None
    for down, words in BROKEN:
        site.down = down
        if session is None:
            session, view = port.open(command, **options)
        else:
            view = press(port, session, "Refresh")
        assert words in says(view), (words, says(view))
    site.down = None
    return session, press(port, session, "Refresh")


# ---- Small ones

def test_mempool(data):
    site = Site({"GET mempool.space/api/v1/fees/recommended": {"fastestFee": 5, "halfHourFee": 3.5, "hourFee": 2, "economyFee": 1, "minimumFee": 1}})
    with drive(data, "mempool", site) as port:
        session, view = recovers(port, site, "index")
        assert titles(view) == ["High Priority", "Medium Priority", "Low Priority", "No Priority", "Minimum Fee"]
        assert extras(view, "Medium Priority") == ["3.5 sat/vB"]
        press(port, session, "Copy Fee", "Medium Priority")
        press(port, session, "Open in Browser", "High Priority")
        assert copied(port) == "3.5" and opened(port)[0].startswith("https://mempool.space")


def test_ricescore(data):
    with drive(data, "ricescore") as port:
        session, view = port.open("index")
        assert list(fields(view)) == ["reach", "impact", "confidence", "effort"] and not view["actions"]
        for name, value in [("reach", "1000"), ("impact", "0,5"), ("confidence", "80"), ("effort", "4")]:
            view = port.act(session, fields(view)[name]["actionId"], value=value)
        assert items(view, "Form.Description")[0]["text"] == "100"
        press(port, session, "Copy Score")
        assert copied(port) == "100"
        press(port, session, "Copy Markdown Table")
        assert copied(port).startswith("| Reach |") and "|:-----:|" in copied(port) and "0,5" in copied(port)
        view = port.act(session, fields(view)["effort"]["actionId"], value="0")
        assert "Enter all four" in items(view, "Form.Description")[0]["text"] and not view["actions"]


def test_china_ip_address(data):
    site = Site({"GET www.taobao.com/help/getip.php": (200, 'ipCallback({ip:"114.114.114.114"})')})
    with drive(data, "china-ip-address", site) as port:
        site.down = (403, "no")
        session, view = port.open("ip")
        assert titles(view) == ["192.0.2.7", "Unknown"] and "HTTP 403" in row(view, "Unknown")["subtitle"]
        site.down = (200, "<html>")
        assert "mainland China" in row(press(port, session, "Refresh"), "Unknown")["subtitle"]
        site.down = None
        view = press(port, session, "Refresh")
        assert titles(view) == ["192.0.2.7", "114.114.114.114"] and extras(view, "114.114.114.114") == ["Public IP address"]
        press(port, session, "Copy Address", "114.114.114.114")
        assert copied(port) == "114.114.114.114"


def test_ios_resolution(data):
    def device(number, name, family, date, **more):
        return {"id": number, "name": name, "family": family, "releaseDate": date, "physicalWidth": 1206, "physicalHeight": 2622, "logicalWidth": 402, "logicalHeight": 874, "ppi": 460, "scaleFactor": 3, "screenDiagonal": "6.3\"", "aspectRatio": "19.5:9", **more}
    table = [device("a", "iPhone 90", "iPhone", "2026-09-19"), device("b", "iPad Ultra", "iPad", "2026-10-20", logicalWidth=None, scaleFactor=None), *[device(f"w{n}", f"Watch {n}", "Apple Watch", "2020-01-01") for n in range(150)]]
    site = Site({"GET raw.githubusercontent.com/raycast/extensions/main/extensions/ios-resolution/src/data/devices.json": table})
    with drive(data, "ios-resolution", site) as port:
        session, view = recovers(port, site, "list-all-devices")
        assert titles(view)[:2] == ["iPad Ultra", "iPhone 90"] and len(items(view)) == 100
        assert len(items(more(port, session))) == 152
        assert facts(view, "iPhone 90")["Physical Resolution"] == "1206 × 2622" and facts(view, "iPhone 90")["Release Date"] == "Sep 19, 2026"
        assert facts(view, "iPad Ultra")["Logical Resolution"] == "Not yet verified" and "Copy Logical Resolution" not in buttons(view, "iPad Ultra")
        press(port, session, "Copy Logical Resolution", "iPhone 90")
        assert copied(port) == "402×874"
        press(port, session, "Copy All Info as JSON", "iPhone 90")
        assert json.loads(copied(port))["ppi"] == 460
        assert choices(view)[:2] == ["All Devices", "iPhone"]
        assert titles(choose(port, session, "iPad")) == ["iPad Ultra"]
        assert "No device matches" in says(port.search(session, "watch"))
    with drive(data, "ios-resolution", Site()) as port:
        assert len(items(port.open("list-all-devices")[1])) == 100, "it opens without a network"


# ---- Swiss ÖV

def test_swiss_ov(data):
    def stop(name, field, at, platform=None):
        return {"station": {"name": name}, field: at, "platform": platform}
    trip = {
        "from": stop("Zürich HB", "departure", "2031-07-01T12:02:00+0200", "31"), "to": stop("Bern, Bärenplatz", "arrival", "2031-07-01T13:10:00+0200"),
        "duration": "00d01:08:00", "transfers": 1, "products": ["IC 1"],
        "sections": [{"journey": {"category": "IC", "number": "1"}, "departure": stop("Zürich HB", "departure", "2031-07-01T12:02:00+0200", "31"), "arrival": stop("Bern", "arrival", "2031-07-01T12:58:00+0200", "5")},
                     {"journey": None, "walk": {"duration": 600}, "departure": stop("Bern", "departure", "2031-07-01T12:58:00+0200"), "arrival": stop("Bern, Bärenplatz", "arrival", "2031-07-01T13:10:00+0200")}],
    }
    api = "GET transport.opendata.ch/v1/connections"
    site = Site({api: {"connections": [trip]}})
    with drive(data, "swiss-ov", site) as port:
        session, view = port.open("search-connection")
        view = submit(port, session, "Search Connections", **{"from": "Zürich"})
        assert fields(view)["to"]["error"] == "Enter a place" and fields(view)["from"]["defaultValue"] == "Zürich" and not site.calls
        view = submit(port, session, "Search Connections", to="Bern", date="morgen")
        assert "Enter a date" in fields(view)["date"]["error"]
        site.down = DOWN
        view = submit(port, session, "Search Connections", date="2031-07-01T10:00:00Z", isArrival=True)
        assert "HTTP 503" in says(view)
        site.down = None
        view = press(port, session, "Refresh")
        assert site.calls[-1][1] == {"from": "Zürich", "to": "Bern", "isArrivalTime": "1", "date": "2031-07-01", "time": "12:00"}
        assert titles(view) == ["IC 1"] and facts(view, "IC 1") | {"Platform": "31", "Duration": "1 h 8 min", "Transfers": "1"} == facts(view, "IC 1")
        text = beside(view, "IC 1")
        assert "# Zürich HB to Bern, Bärenplatz" in text and "*IC 1*" in text and "*On foot*" in text and "platform 5" in text
        assert view["root"]["props"]["isShowingDetail"] is True
        assert view["root"]["type"] == "List" and back(port, session)["root"]["type"] == "Form"
        site.table[api] = {"connections": []}
        assert "No Connection Found" in says(submit(port, session, "Search Connections", **{"from": "Nirgends", "date": ""}))
        session, view = port.open("connection-history")
        assert titles(view) == ["Nirgends to Bern", "Zürich to Bern"]
        assert titles(port.search(session, "zür")) == ["Zürich to Bern"]
        view = press(port, session, "Open", "Zürich to Bern")
        assert (fields(view)["to"]["defaultValue"], fields(view)["isArrival"]["defaultValue"]) == ("Bern", True) and fields(view)["date"]["defaultValue"].startswith("2031-0")
        back(port, session)
        press(port, session, "Delete", "Zürich to Bern")
        assert titles(port.search(session, "")) == ["Nirgends to Bern"]
        _, view = port.open("search-connection")
        assert fields(view)["from"]["defaultValue"] == "Nirgends", "the last search is offered again"


# ---- BookStack

def test_bookstack(data):
    own = {"baseUrl": "https://docs.example.com/", "tokenId": "TOKENID123", "tokenSecret": "TOKENSECRET456"}
    page = {"name": "Installation", "type": "page", "url": "https://docs.example.com/books/a/page/installation", "preview_html": {"content": "How to <strong>install</strong> &amp; run"}}
    book = {"name": "Handbook", "type": "book", "url": "https://docs.example.com/books/handbook", "preview_html": {"content": ""}}

    def search(query, *_):
        return {"data": [page] if query["page"] == "1" else [book], "total": 2}

    def books(query, *_):
        first = int(query["offset"])
        return {"data": [{"name": f"Book {n}", "slug": f"book-{n}", "description": "<p>Text</p>"} for n in range(first, min(first + 500, 700))], "total": 700}
    site = Site({"GET docs.example.com/api/search": search, "GET docs.example.com/api/books": books,
                 "GET docs.example.com/api/shelves": {"data": [{"name": "Regal", "slug": "regal", "description": "Все книги"}], "total": 1}})
    with drive(data, "bookstack", site, ["TOKENID123", "TOKENSECRET456"]) as port:
        session, view = port.open("search-command")
        assert "Not Set Up" in says(view)
        press(port, session, "Open Settings")
        assert told(port, "host.settings.open")
        assert "Address Not Valid" in says(port.open("search-command", preferences={**own, "baseUrl": "docs.example.com"})[1])
        session, view = port.open("search-command", preferences=own)
        assert "Type a word" in says(view) and not site.calls
        view = port.search(session, "install")
        assert titles(view) == ["Installation"] and row(view, "Installation")["subtitle"] == "How to install & run" and extras(view, "Installation") == ["page"]
        assert site.calls[-1][3]["authorization"] == "Token TOKENID123:TOKENSECRET456" and site.calls[-1][1]["query"] == "install"
        assert titles(more(port, session)) == ["Installation", "Handbook"] and not port.now[session]["root"]["props"]["pagination"]["hasMore"]
        press(port, session, "Open URL", "Installation")
        press(port, session, "Copy Link", "Handbook")
        assert opened(port) == [page["url"]] and copied(port) == book["url"]
        for down, words in [((401, {}), "did not accept"), ((403, {}), "permission to use the API"), ((404, "<h1>"), "no BookStack API"), ((302, "", {"Location": "/evil.example/api/search"}), "token is not sent there"), ((200, {"error": 1}), "cannot read"), (DOWN, "HTTP 503")]:
            site.down = down
            assert words in says(press(port, session, "Refresh")), words
        assert not site.sent("evil.example")
        site.down = None
        assert titles(press(port, session, "Refresh")) == ["Installation"]
        session, view = port.open("show-all-books", preferences=own)
        assert len(items(view)) == 100 and extras(view, "Book 0") == ["/books/book-0"]
        assert titles(port.search(session, "book 699")) == ["Book 699"]
        press(port, session, "Open in Browser")
        assert opened(port)[-1] == "https://docs.example.com/books/book-699"
        session, view = port.open("show-all-shelves", preferences=own)
        assert titles(view) == ["Regal"] and row(view, "Regal")["subtitle"] == "Все книги" and "View Shelf" in buttons(view, "Regal")


# ---- Coins

def test_coin_caster(data):
    api = "GET coin-caster-api.daniel-191.workers.dev/"

    def coin(name, symbol, price, cap):
        return {"id": name.lower(), "symbol": symbol, "name": name, "image": "https://assets.example/a.png", "current_price": price, "price_change_percentage_24h": -1.234, "market_cap": cap, "total_volume": 5000}
    pages = {"1": [coin("Bitcoin", "btc", 46867.4549, 9e11), coin("Ethereum", "eth", 3000, 3e11)], "2": [coin("Wrapped", "wbtc", 46800, 1e10)]}
    now = int(time.time() * 1000)
    chart = [{"timestamp": now - 90_000_000, "price": 1}, {"timestamp": now - 5000, "price": 100}, {"timestamp": now - 1000, "price": 120}]
    site = Site({api + "coins": lambda query, *_: pages[query["page"]], api + "chart/bitcoin": chart, api + "chart/wrapped": []})
    with drive(data, "coin-caster", site) as port:
        session, view = recovers(port, site, "token-prices")
        assert sections(view) == {"All Tokens": ["BTC", "ETH", "WBTC"]} and extras(view, "BTC") == ["$46,867.45"]
        assert facts(view, "BTC")["Price Change (24h)"] == "-1.23%"
        assert titles(port.search(session, "btc")) == ["BTC", "WBTC"]
        assert sections(press(port, session, "Add to Watchlist", "WBTC")) == {"Watchlist": ["WBTC"], "All Tokens": ["BTC"]}
        view = press(port, session, "Show Chart", "BTC")
        assert "data:image/svg+xml" in says(view) and "Last 24 hours" in says(view) and facts(view)["Price"] == "$46,867.45"
        press(port, session, "View on CoinGecko")
        assert opened(port) == ["https://www.coingecko.com/en/coins/bitcoin"]
        back(port, session)
        assert "no prices of the last 24 hours" in says(press(port, session, "Show Chart", "WBTC"))
        site.table[api + "coins"] = lambda query, *_: pages["2"] if query["page"] == "2" else DOWN
        session, view = port.open("token-prices")
        assert sections(view) == {"Watchlist": ["WBTC"]}, "one of two pages is enough, and the watchlist is kept"
        assert sections(press(port, session, "Remove from Watchlist", "WBTC")) == {"All Tokens": ["WBTC"]}


def dropstab(price="46867.4549"):
    host = "api2.icodrops.com/portfolio/api/"

    def coin(number, name, symbol):
        return {"currencyId": number, "name": name, "symbol": symbol, "slug": name.lower(), "rank": number, "image": "https://img.example/a.png", "price": {"USD": price}, "marketCap": {"USD": "900000000000"}, "change": {"1D": {"USD": "-2.5"}}, "links": [{"type": "TWITTER", "link": "https://x.example/btc"}, {"type": "WEBSITE", "link": "javascript:alert(1)"}]}
    btc, eth = coin(1, "Bitcoin", "BTC"), coin(2, "Ethereum", "ETH")

    def market(number, volume, kind="SPOT"):
        return {"id": number, "type": kind, "base": "BTC", "quote": "USDT", "price": {"USD": price}, "volume24h": volume, "exchangeName": f"Exchange {number}", "exchangeImage": None, "link": f"https://exchange.example/{number}"}

    def markets(_, body, __):
        if "timeframe" in body:
            return {"markets": {"content": [btc if body["order"] == "DESC" else eth]}}
        content = [{**btc, "markets": [market(10, "5"), market(11, "2500000"), market(12, "9", "PERPETUAL")]}, eth]
        return {"markets": {"content": [one for one in content if one["currencyId"] in body["currencyIds"]]}}
    return Site({f"POST {host}marketTotal/search": lambda _, body, __: {"markets": [btc] if "b" in body["query"] else []}, f"POST {host}markets": markets, f"GET {host}markets/mostSearched": [btc, eth]})


def test_dropstab_coins(data):
    site = dropstab()
    with drive(data, "dropstab", site) as port:
        session, view = recovers(port, site, "search-crypto")
        assert sections(view) == {"Trending": ["BTC", "ETH"]} and extras(view, "BTC") == ["# 1", "$ 46,867.45 USD", "900.00 B"]
        assert "Open Twitter" in buttons(view, "BTC") and "Open Website" not in buttons(view, "BTC")
        press(port, session, "Open in DropsTab", "BTC")
        assert opened(port) == ["https://dropstab.com/coins/bitcoin"]
        assert "mode" not in port.refresh(session) or not port.refresh(session).get("root"), "without favorites there is nothing to renew"
        assert sections(press(port, session, "Add to Favorites", "ETH"))["Favorites"] == ["ETH"]
        site.table = dropstab("50000").table
        assert extras(port.refresh(session), "ETH")[1] == "$ 50,000 USD", "the prices of favorites follow"
        assert sections(port.search(session, "bit")) == {"Results": ["BTC"]}
        assert "No coin has this name" in says(port.search(session, "zzz"))
        site.down = DOWN
        assert "HTTP 503" in says(port.search(session, "bit"))
        view = port.search(session, "")
        assert titles(view) == ["ETH", "Trending coins could not be loaded"], "favorites are shown without a network"
        press(port, session, "Remove from Favorites", "ETH")
        site.down = None
        assert sections(press(port, session, "Refresh")) == {"Trending": ["BTC", "ETH"]}
        session, view = recovers(port, site, "gainers-and-losers")
        assert sections(view) == {"Gainers": ["BTC"], "Losers": ["ETH"]} and extras(view, "BTC")[-1] == "-2.50%" and "Add to Favorites" not in buttons(view, "BTC")


def test_dropstab_pairs(data):
    site = dropstab()
    with drive(data, "dropstab", site) as port:
        session, view = port.open("exchange-search")
        assert "Type a coin" in says(view) and not site.calls
        site.down = DOWN
        assert "HTTP 503" in says(port.search(session, "btc"))
        site.down = None
        view = press(port, session, "Refresh")
        assert sections(view) == {"Bitcoin (BTC)": ["BTCUSDT", "BTCUSDT"]}
        first = items(view)[0]
        assert first["subtitle"] == "Market: SPOT - Price: 46867.4549$ - Volume: $2.50 M" and first["accessories"][0]["text"] == "Exchange 11"
        press(port, session, "Open in Browser")
        assert opened(port) == ["https://exchange.example/11"]
        press(port, session, "Add to Favorites")
        _, view = port.open("exchange-search")
        assert sections(view) == {"Favorites": ["BTCUSDT"]} and "No exchange pair" in says(port.search(session, "zzz"))


def test_dropstab_addresses(data):
    site, address = Site(), "0x" + "aB" * 20
    with drive(data, "dropstab", site) as port:
        session, view = port.open("search-wallet", arguments={"startAddressOrHash": address})
        assert len(items(view)) == 16 and extras(view, address) == ["View on Etherscan"]
        press(port, session, "View on DeBank")
        press(port, session, "Copy Address or Hash")
        assert opened(port) == [f"https://debank.com/profile/{address}"] and copied(port) == address
        press(port, session, "Add to Favorites")
        assert len(items(port.search(session, "0x" + "1f" * 32))) == 15
        assert "not a whole wallet address" in says(port.search(session, "0x12"))
        view = port.search(session, "")
        assert sections(view) == {"Favorites": [address]}
        assert "Type or paste" in says(press(port, session, "Remove from Favorites")) and not site.calls


def test_dropstab_numbers(data):
    site = Site()
    with drive(data, "dropstab", site) as port:
        session, view = port.open("gas-tracker")
        assert "No Longer Offered" in says(view)
        press(port, session, "Open DropsTab")
        assert opened(port) == ["https://dropstab.com/"]
        site.table["GET dropscapital.com/api/widgets/eth-gas/"] = [{"gas_type": "Base", "fast_usd": 1, "normal_usd": 0.5, "slow_usd": 0.25}]
        assert "| ETH Send | $1.00 | $0.50 | $0.25 |" in says(press(port, session, "Refresh"))
        session, view = port.open("macro-view")
        assert "No Longer Offered" in says(view)
        site.down = DOWN
        assert "HTTP 503" in says(press(port, session, "Refresh"))
        site.down = None
        site.table["GET dropscapital.com/api/widgets/"] = {"btc_etf": {"inflow": 12.5, "date": "2026-12-24"}, "gold": {"price": 4000, "change_1d": 1}}
        assert "**Gold**: $4000.00, +1.00% ↑" in says(press(port, session, "Refresh"))


# ---- SVG Studio

def test_svg_studio(data):
    red = '<svg width="10" height="20"><script>alert(1)</script><image href="https://evil.example/a.png" width="5" height="5"/><rect width="10" height="20" fill="#f00"/></svg>'
    clip, site = {"text": "just words"}, Site()
    with drive(data, "svg-studio", site, clipboard_read=lambda _: dict(clip)) as port:
        session, view = port.open("index")
        assert fields(view)["code"]["defaultValue"] == ""
        for text, words in [("", "Paste the code"), ("hello", "no <svg>"), ("<svg><g></svg>", "could not be read")]:
            assert words in fields(submit(port, session, "Preview SVG", code=text))["code"]["error"]
        assert fields(port.now[session])["code"]["defaultValue"] == "<svg><g></svg>", "what was typed stays"
        view = submit(port, session, "Preview SVG", code=f"Here it is:\n```\n{red}\n```")
        picture = base64.b64decode(says(view).split("base64,")[1].rstrip(")"))
        assert picture.startswith(b"\x89PNG") and facts(view) == {"Size": "10 × 20", "Export Scale": "2x"}
        assert notice(press(port, session, "Copy PNG")) == "Copied 20 × 40 pixels"
        assert Path(told(port, "host.clipboard.writeImage")[0]["path"]).read_bytes().startswith(b"\x89PNG")
        press(port, session, "Export at 4x")
        assert "Saved svg-" in notice(press(port, session, "Save PNG to Downloads"))
        saved = list((Path(data) / "Downloads").iterdir())
        assert len(saved) == 1 and saved[0].read_bytes()[16:24] == (40).to_bytes(4, "big") + (80).to_bytes(4, "big")
        press(port, session, "Copy SVG Code")
        assert "<rect" in copied(port) and copied(port).startswith("<svg xmlns=") and not site.calls
        view = press(port, session, "Edit Code")
        assert "<rect" in fields(view)["code"]["defaultValue"]
        clip["text"] = red
        assert facts(port.open("index")[1])["Size"] == "10 × 20", "an SVG on the clipboard is shown at once"


# ---- Yomicast

def jmdict(*words):
    def word(number, kanji, kana, common, *glosses):
        def forms(texts):
            return [{"text": text, "common": common, "tags": []} for text in texts]
        example = {"text": kana[0], "sentences": [{"land": "jpn", "text": "酒を飲む。"}, {"land": "eng", "text": "I drink sake."}]}
        return {"id": str(number), "kanji": forms(kanji), "kana": forms(kana), "sense": [{"partOfSpeech": ["n", "v5r"], "gloss": [{"lang": "eng", "text": text} for text in glosses], "examples": [example]}]}
    out = io.BytesIO()
    with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as archive:
        archive.writestr("jmdict-examples-eng-3.json", json.dumps({"version": "3", "dictDate": "2026-12-21", "tags": {"n": "noun", "v5r": "Godan verb"}, "words": [word(*one) for one in words]}, ensure_ascii=False))
    return out.getvalue()


SAKE, SALMON = (1, ["酒"], ["さけ"], True, "alcohol", "sake"), (2, ["鮭"], ["サケ"], False, "salmon")


def releases(site, tag, archive):
    name = "jmdict-examples-eng-3.json.zip"
    asset = {"name": name, "size": len(archive), "browser_download_url": f"https://github.com/scriptin/jmdict-simplified/releases/download/{tag}/{name}"}
    site.table["GET api.github.com/repos/scriptin/jmdict-simplified/releases/latest"] = {"tag_name": tag, "assets": [{"name": "jmdict-eng-3.json.zip"}, asset]}
    site.table[f"GET github.com/scriptin/jmdict-simplified/releases/download/{tag}/{name}"] = (302, "", {"Location": "/objects.githubusercontent.com/file"})
    site.table["GET objects.githubusercontent.com/file"] = lambda *_: (200, archive)


def updating(view):
    return "Updating the Dictionary" in says(view)


def test_yomicast(data):
    site = Site()
    with drive(data, "yomicast", site) as port:
        session, view = port.open("translate")
        assert "Dictionary Not Set Up" in says(view) and "15 MB" in says(view) and not site.calls
        site.down = (403, {})
        assert updating(press(port, session, "Update Dictionary"))
        assert "limits how often" in says(settle(port, session, updating))
        site.down = None
        releases(site, "r1", jmdict(SAKE, SALMON))
        press(port, session, "Update Dictionary")
        view = settle(port, session, updating)
        assert "Search in Japanese or English" in says(view) and "CC BY-SA 4.0" in says(view) and "2026-12-21" in says(view)
        done = len(site.calls)
        assert titles(port.search(session, "さけ")) == ["酒", "鮭"] == titles(port.search(session, "sake")) and titles(port.search(session, "salmon")) == ["鮭"]
        assert "No Word Found" in says(port.search(session, "猫"))
        view = port.search(session, "酒")
        assert row(view, "酒")["subtitle"] == "さけ" and extras(view, "酒") == ["alcohol"]
        press(port, session, "Copy Word", "酒")
        assert copied(port) == "酒"
        view = press(port, session, "Toggle Detail", "酒")
        assert view["root"]["props"]["isShowingDetail"] and "##### Noun, Godan verb" in beside(view, "酒") and "I drink sake." in beside(view, "酒") and "EDRDG" in beside(view, "酒")
        view = press(port, session, "About the Dictionary", "酒")
        assert "Electronic Dictionary Research and Development Group" in says(view) and "Attribution-ShareAlike 4.0" in says(view)
        press(port, session, "Open License")
        assert opened(port) == ["https://creativecommons.org/licenses/by-sa/4.0/"] and len(site.calls) == done, "no request is made for a search"
    with drive(data, "yomicast", site) as port:
        assert "up to date" in notice(port.open("update-dictionary")[1]) and len(site.calls) == done + 1
        releases(site, "r2", b"no archive")
        port.open("update-dictionary", error="could not be read")
        session, _ = port.open("translate")
        assert titles(port.search(session, "さけ")) == ["酒", "鮭"], "a failure keeps the old words"
        releases(site, "r2", jmdict(SAKE, SALMON, (3, ["酒屋"], ["さかや"], False, "liquor store")))
        assert "3 entries" in notice(port.open("update-dictionary")[1])
        assert titles(port.search(session, "酒")) == ["酒", "酒屋"]
        site.down = DOWN
        port.open("update-dictionary", error="HTTP 503")


def test_yomicast_cancels_an_update(data):
    site, go_on = Site(), Event()
    releases(site, "r1", b"")
    site.table["GET objects.githubusercontent.com/file"] = lambda *_: (go_on.wait(30), (200, jmdict(SAKE)))[1]
    try:
        with drive(data, "yomicast", site) as port:
            session, _ = port.open("translate")
            press(port, session, "Update Dictionary")
            settle(port, session, lambda view: "Downloading" not in says(view))
            port.open("update-dictionary", error="being updated")
            assert "Cancelling" in says(press(port, session, "Cancel Update"))
            assert "was cancelled" in says(settle(port, session, updating))
            go_on.set()
            press(port, session, "Update Dictionary")
            settle(port, session, updating)
            assert titles(port.search(session, "sake")) == ["酒"]
    finally:
        go_on.set()


# ---- Klu

def klu():
    base = "GET api.klu.ai/v1/"
    act = [
        {"guid": "g2", "name": "Old one", "description": "", "status": "DRAFT", "updatedAt": "2026-01-01T00:00:00.123456", "meta_data": {}},
        {"guid": "g1", "name": "Translate", "description": "Into French", "status": "ACTIVE", "updatedAt": "2026-06-01T00:00:00Z", "meta_data": {"variables": ["town", "Name"]}},
    ]
    entries = [{"guid": "d1", "input": "Bonjour?", "output": "**Salut** 👋", "full_prompt_sent": "", "createdAt": "2026-06-01T00:00:00Z", "latency": 850, "num_input_tokens": 12, "num_output_tokens": 3, "meta_data": {"source": "SDK", "generationCost": 0.5, "inputCost": 0.2, "outputCost": 0}}]
    return Site({
        base + "workspace/current": {"project_guid": "w1", "slug": "Team"},
        base + "workspace/w1/apps": [{"guid": "a1", "id": 7, "name": "Main"}, {"guid": "a2", "id": 8, "name": "Second"}],
        base + "apps/a1/actions": act, base + "apps/a2/actions": [], base + "actions/g1": {"model": "m1"}, base + "models/m1": {"llm": "a-model-with-a-very-long-name"},
        base + "actions/g1/data": lambda *_: list(entries), base + "actions/g1/versions": {"data": [{"guid": "v1", "environment": "production", "updatedAt": "2026-06-01T00:00:00Z"}]},
        base + "actions/g1/skills": [{"name": "Search", "metadata": {"a": 1}, "created_at": "2026-06-01T00:00:00Z"}], base + "actions/g1/context": [{"name": "Handbook", "description": "All rules"}],
        "POST api.klu.ai/v1/actions/": {"msg": "ok"}, base + "actions/g2/data": [],
    })


KLU = {"apiKey": "KLUKEY123"}


def test_klu_search(data):
    site = klu()
    with drive(data, "klu-ai", site, ["KLUKEY123"]) as port:
        session, view = port.open("search-actions")
        assert "API Key Missing" in says(view) and "Open Settings" in [a["title"] for a in view["actions"]] and not site.calls
        session, view = recovers(port, site, "search-actions", preferences=KLU)
        site.down = (401, {})
        assert "did not accept" in says(press(port, session, "Refresh"))
        site.down = None
        view = press(port, session, "Refresh")
        assert titles(view) == ["Translate", "Old one"] and extras(view, "Translate")[:2] == ["ACTIVE", "a-model-with-a-very-..."] and extras(view, "Old one")[1] == "No model"
        assert all(call[3]["authorization"] == "Bearer KLUKEY123" for call in site.calls)
        view = press(port, session, "Open Action", "Translate")
        assert titles(view) == ["Bonjour?"] and beside(view, "Bonjour?") == "**Salut** 👋"
        assert facts(view, "Bonjour?") | {"Source": "SDK", "Latency": "850 ms", "Generation cost": "$0.5", "Input token": "12"} == facts(view, "Bonjour?") and "Output token" not in facts(view, "Bonjour?")
        press(port, session, "Copy Output")
        assert copied(port) == "**Salut** 👋"
        press(port, session, "Copy Prompt", error="Nothing to Copy")
        press(port, session, "Open in Browser")
        assert opened(port) == ["https://app.klu.ai/team/apps/7/data?action=g1&guid=d1"]
        assert titles(choose(port, session, "Version")) == ["v1"] and extras(port.now[session], "v1")[0] == "production"
        assert titles(choose(port, session, "Skill")) == ["Search"] and titles(choose(port, session, "Context")) == ["Handbook"]
        back(port, session)
        assert dropdown(press(port, session, "Open Action", "Translate"))["props"]["value"] == "Context", "the view is remembered"
        back(port, session)
        assert "no action yet" in says(choose(port, session, "a2"))
        assert dropdown(port.open("search-actions", preferences=KLU)[1])["props"]["value"] == "a2"


def test_klu_send(data):
    site = klu()
    with drive(data, "klu-ai", site, ["KLUKEY123"]) as port:
        session, view = recovers(port, site, "send-prompt", preferences=KLU)
        assert list(fields(view)) == ["application", "action", "v0-g1", "v1-g1"] and fields(view)["v0-g1"]["title"] == "TOWN"
        submit(port, session, "Send Prompt", v0="Paris", error="A Field Is Empty")
        assert not site.sent("POST")
        view = submit(port, session, "Send Prompt", v0="Paris", v1="Аня")
        assert site.sent("POST")[0][2] == {"input": {"town": "Paris", "Name": "Аня"}, "action": "g1", "streaming": False, "async_mode": False}
        assert titles(view) == ["Bonjour?"], "the answers of the action are shown"
        back(port, session)
        view = port.act(session, fields(port.now[session])["action"]["actionId"], value="g2")
        assert list(fields(view)) == ["application", "action", "prompt-g2"]
        site.table["POST api.klu.ai/v1/actions/"] = DOWN
        submit(port, session, "Send Prompt", prompt="Hi", error="Service Trouble")
        site.table["POST api.klu.ai/v1/actions/"] = {}
        submit(port, session, "Send Prompt", prompt="Hi")
        assert site.sent("POST")[-1][2]["input"] == "Hi"
        back(port, session)
        view = port.act(session, fields(port.now[session])["application"]["actionId"], value="a2")
        assert items(view, "Form.Description")[0]["title"] == "No Action"


# ---- Clipyai

OPENAI = "POST api.openai.com/v1/chat/completions"
AI = {"apiKey": "sk-SECRETKEY99"}


def event(piece, end=None):
    return f"data: {json.dumps({'choices': [{'delta': {'content': piece}, 'finish_reason': end}]})}\n\n"


def sse(*pieces, end="stop"):
    """An answer in pieces. Without an end the connection has dropped."""
    text = ": hello\n\n" + "".join(map(event, pieces))
    return 200, text + (event("", end) + "data: [DONE]\n\n" if end else ""), {"Content-Type": "text/event-stream"}


def thinking(view):
    return facts(view).get("Status") == "Thinking..."


def clipboard(clip):
    return lambda params: {"text": clip.get("text")} if params["format"] == "text" else {"data": clip.get("picture")}


def test_clipyai_actions(data):
    clip, site = {}, Site({OPENAI: sse("Кратко: ", "**да** 👋")})
    with drive(data, "clipyai", site, ["sk-SECRETKEY99"], clipboard_read=clipboard(clip)) as port:
        session, view = port.open("clipyai", preferences=AI)
        assert sections(view)["Chat"] == ["Start Chat"] and len(sections(view)["Quick Actions"]) == 6 and extras(view, "Summarize") == ["No content"]
        press(port, session, "Summarize", "Summarize", error="No Content")
        press(port, session, "Start Chat", "Start Chat", error="No Content")
        clip["text"] = "Длинный текст"
        view = press(port, session, "Refresh Clipboard", "Current Clipboard (empty)")
        assert row(view, "Current Clipboard (text)")["subtitle"] == "Длинный текст" and not site.calls, "nothing is sent by looking"
        press(port, session, "Copy Clipboard Text")
        assert copied(port) == "Длинный текст"
        press(port, session, "Summarize", "Summarize")
        view = settle(port, session, thinking)
        assert says(view).endswith("Кратко: **да** 👋") and facts(view)["Status"] == "Ready"
        body = site.calls[0][2]
        assert (body["model"], body["temperature"], body["max_completion_tokens"], body["stream"]) == ("gpt-6-luna", 0.7, 1000, True)
        assert body["messages"][0]["content"].endswith("\n\nДлинный текст") and site.calls[0][3]["authorization"] == "Bearer sk-SECRETKEY99"
        press(port, session, "Copy Result")
        assert copied(port) == "Кратко: **да** 👋"
        view = press(port, session, "Expand to Chat")
        assert facts(view)["Messages"] == "2"
        press(port, session, "Send Message")
        submit(port, session, "Send Message", message=" ", error="Empty Message")
        site.table[OPENAI] = sse("Mehr")
        submit(port, session, "Send Message", message="Weiter?")
        view = settle(port, session, thinking)
        assert facts(view)["Messages"] == "4" and [m["role"] for m in site.calls[-1][2]["messages"]] == ["user", "assistant", "user"]
        press(port, session, "Copy Last Response")
        assert copied(port) == "Mehr"
        press(port, session, "Copy Full Conversation")
        assert copied(port).startswith("assistant: Mehr\n\nuser: Weiter?")
        for _ in range(2):
            view = back(port, session)
        view = press(port, session, "View History", "Summarize")
        assert titles(view) == ["Summarize"] and "clipboard contents" in next(iter(sections(view)))
        press(port, session, "Copy Result")
        assert copied(port) == "Кратко: **да** 👋"
        assert "**да**" in says(press(port, session, "Open Result"))
        back(port, session)
        port.say["response"] = 0
        press(port, session, "Clear History")
        assert titles(port.now[session]) == ["Summarize"]
        port.say["response"] = 1
        assert "No History" in says(press(port, session, "Clear History"))
        assert "Длинный".encode() not in b"".join(file.read_bytes() for file in Path(data).rglob("*") if file.is_file())


def test_clipyai_failures(data):
    clip, site = {"text": "text"}, Site()
    with drive(data, "clipyai", site, ["sk-SECRETKEY99"], clipboard_read=clipboard(clip)) as port:
        session, _ = port.open("clipyai")
        press(port, session, "Explain", "Explain")
        view = settle(port, session, thinking)
        assert "API Key Missing" in says(view) and "Open Settings" in buttons(view) and not site.calls
        session, _ = port.open("clipyai", preferences=AI)
        press(port, session, "Explain", "Explain")
        for answer, words in [((401, {"error": {"message": "Incorrect key: sk-SECRETKEY99"}}), "did not accept"), ((429, {"error": {"code": "insufficient_quota"}}), "no credit left"), ((429, {}), "limits how often"), ((302, "", {"Location": "/evil.example/"}), "HTTP 302"),
                              (DOWN, "HTTP 503"), ((200, "no json"), "cannot read"), (sse("Half", end=None), "before the answer was complete"), (sse(), "empty answer"), (sse("", end="length"), "Raise Max Tokens")]:
            settle(port, session, thinking)
            site.table[OPENAI] = answer
            press(port, session, "Try Again")
            assert words in says(settle(port, session, thinking)), words
        assert not site.sent("evil.example")
        site.table[OPENAI] = sse("Fertig")
        press(port, session, "Try Again")
        assert says(settle(port, session, thinking)).endswith("Fertig")
        session, _ = port.open("clipyai", preferences={**AI, "historyLimit": "0"})
        press(port, session, "Explain", "Explain")
        settle(port, session, thinking)
        back(port, session)
        assert extras(press(port, session, "View History", "Explain"), "Explain") == ["6 chars"], "a limit of 0 adds nothing"


def test_clipyai_pictures(data):
    clip, site = {"picture": "data:image/png;base64," + PNG}, Site({OPENAI: sse("A dot")})
    with drive(data, "clipyai", site, clipboard_read=clipboard(clip)) as port:
        session, view = port.open("clipyai", preferences={**AI, "model": "gpt-6.2-sol"})
        assert "Current Clipboard (image)" in titles(view)
        press(port, session, "Explain", "Explain")
        view = settle(port, session, thinking)
        body = site.calls[0][2]
        assert body["messages"][0]["content"][1]["image_url"]["url"] == "data:image/png;base64," + PNG and "temperature" not in body and facts(view)["Images"] == "1"
        folder = Path(data) / "pictures"
        assert [file.read_bytes() for file in folder.iterdir()] == [base64.b64decode(PNG)]
        back(port, session)
        press(port, session, "View History", "Explain")
        press(port, session, "Clear History")
        assert not list(folder.iterdir()), "the picture goes away with the history"


def test_clipyai_hotkeys(data):
    with drive(data, "clipyai", clipboard_read=clipboard({"text": "x"})) as port:
        session, _ = port.open("clipyai", preferences=AI)
        press(port, session, "Manage Hotkeys", "Email")
        press(port, session, "Add New Hotkey", "Email")
        submit(port, session, "Add Hotkey", title="Haiku", error="Missing Fields")
        view = submit(port, session, "Add Hotkey", title="Haiku", subtitle="Ein Gedicht", prompt="Write a haiku:", icon="star")
        assert "Hotkey saved" in notice(view) and titles(view)[-1] == "Haiku"
        view = press(port, session, "Edit Hotkey", "Email")
        assert "email" in next(p for key, p in fields(view).items() if key.startswith("prompt"))["defaultValue"]
        assert "Mail" in titles(submit(port, session, "Update Hotkey", title="Mail"))
        port.say["response"] = 0
        press(port, session, "Delete Hotkey", "Mail")
        port.say["response"] = 1
        assert "Mail" not in titles(press(port, session, "Delete Hotkey", "Mail"))
        view = back(port, session)
        assert sections(view)["Quick Actions"][-1] == "Haiku" and "Mail" not in titles(view), "the first screen follows"
        press(port, session, "Manage Hotkeys", "Haiku")
        view = press(port, session, "Reset to Defaults", "Haiku")
        assert len(titles(view)) == 6 and "Email" in titles(view)


@contextmanager
def slow_openai(piece):
    """A server that sends one piece of an answer and then nothing until the test is over."""
    over = Event()

    class Handler(BaseHTTPRequestHandler):
        def do_POST(self):
            self.rfile.read(int(self.headers["Content-Length"]))
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            self.wfile.write(event(piece).encode())
            self.wfile.flush()
            over.wait(60)

        def log_message(self, *_):
            pass
    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    server.daemon_threads, server.handle_error = True, lambda *_: None
    Thread(target=server.serve_forever, daemon=True).start()
    try:
        yield f"http://127.0.0.1:{server.server_port}"
    finally:
        over.set()
        server.shutdown()
        server.server_close()


def test_clipyai_keeps_what_arrived(data):
    def waiting(view):
        return "Anfang" not in says(view)
    with slow_openai("Anfang") as origin, drive(data, "clipyai", origin=origin, clipboard_read=clipboard({"text": "x"})) as port:
        session, _ = port.open("clipyai", preferences=AI)
        press(port, session, "Explain", "Explain")
        settle(port, session, waiting)
        view = press(port, session, "Stop")
        assert facts(view)["Status"] == "Stopped" and says(view).endswith("Anfang")
        back(port, session)
        press(port, session, "Improve Writing", "Improve Writing")
        settle(port, session, waiting)
        port.dispose(session)
        session, _ = port.open("clipyai", preferences=AI)
        assert titles(press(port, session, "View History", "Explain")) == ["Improve Writing", "Explain"]


# ---- Zerion

W1, W2, W3 = "0x" + "a1" * 20, "0x" + "b2" * 20, "9WzDXwBbmkg8ZTbNMqUxvQRAyrZzDsGYdLVL9zYtAWWM"
ZKEY = {"apiKey": "zk_SECRET777"}
API = "GET api.zerion.io/v1/"


def zerion():
    def held(number, token, chain, app, kind, quantity, value, percent):
        name = {"eth": "Ether", "usdc": "USD Coin"}[token]
        info = {"name": name, "symbol": token.upper(), "icon": {"url": "https://img.example/a.png"}, "implementations": [{"chain_id": "ethereum", "address": None}, {"chain_id": "base", "address": "0xc0"}]}
        links = {"chain": {"data": {"id": chain}}, "fungible": {"data": {"id": token}}} | ({"dapp": {"data": {"id": app}}} if app else {})
        return {"id": number, "attributes": {"position_type": kind, "quantity": {"float": quantity}, "value": value, "price": value / quantity, "changes": {"percent_1d": percent}, "fungible_info": info}, "relationships": links}
    all_held = [held("1", "eth", "ethereum", None, "wallet", 1, 3000, 2), held("2", "eth", "base", None, "wallet", 0.5, 1500, 2), held("3", "usdc", "base", None, "wallet", 100, 100, 0),
                held("4", "eth", "ethereum", "aave-v3", "deposit", 2, 6000, 2), held("5", "usdc", "ethereum", "aave-v3", "loan", 1000, 1000, 0)]

    def on(query, rows):
        chain = query.get("filter[chain_ids]")
        return [one for one in rows if chain in (None, one["relationships"]["chain"]["data"]["id"])]

    def positions(query, *_):
        rows, second = on(query, all_held), query.get("page[after]")
        # In two pages.
        link = f"https://api.zerion.io/v1/wallets/{W1}/positions/?page[after]=2" if len(rows) == 5 and not second else None
        return {"links": {"next": link}, "data": rows[2:] if second else rows[:2] if link else rows}

    def move(number, kind, days, **more):
        at = (datetime.now(timezone.utc) - timedelta(days=days)).strftime("%Y-%m-%dT%H:%M:%SZ")
        token = {"fungible_info": {"id": "eth", "name": "Ether", "symbol": "ETH"}, "quantity": {"float": 0.5}, "value": 1500, "direction": "in" if kind == "receive" else "out", "sender": W2, "recipient": W2}
        return {"id": f"t{number}", "attributes": {"operation_type": kind, "hash": f"0x{number:064x}", "status": "confirmed", "mined_at": at, "mined_at_block": 5, "nonce": 1, "sent_from": W1, "sent_to": W2, "transfers": [token], "approvals": [], "fee": {"quantity": {"float": 0.001}, "fungible_info": {"symbol": "ETH"}, "value": 3}, **more}, "relationships": {"chain": {"data": {"id": "ethereum"}}}}
    first = [move(1, "receive", 0), move(2, "send", 0, status="failed"), *[move(n, "trade", 40) for n in range(3, 21)]]

    def transactions(query, *_):
        if query.get("page[after]"):
            return {"links": {}, "data": [move(99, "mint", 400)]}
        size = int(query["page[size]"])
        return {"links": {"next": f"https://api.zerion.io/v1/wallets/{W1}/transactions/?page[after]=x" if size == 20 else None}, "data": on(query, first)[:size]}

    def pnl(query, *_):
        stats = {"total_gain": 500, "realized_gain": -100, "unrealized_gain": 600, "total_invested": 1000, "net_invested": 900, "relative_total_gain_percentage": 50, "average_buy_price": 2000}
        by = {"by_implementation": {query["filter[fungible_implementations]"]: stats}} if "filter[fungible_implementations]" in query else {"by_id": {query["filter[fungible_ids]"]: stats}}
        return {"data": {"attributes": {"total_gain": 1, "breakdown": by}}}

    def portfolio(total):
        return {"data": {"attributes": {"total": {"positions": total}, "changes": {"absolute_1d": -50, "percent_1d": -0.52}, "positions_distribution_by_chain": {"base": 1600, "ethereum": 8000}}}}

    def chart(*values):
        return {"data": {"attributes": {"points": [[1_760_000_000 + n * 60, value] for n, value in enumerate(values)]}}}
    market = {"price": 3000, "market_cap": 3.6e11, "fully_diluted_valuation": 3.6e11, "circulating_supply": 1.2e8, "total_supply": 1.2e8, "changes": {"percent_1d": 2, "percent_30d": -10, "percent_90d": None, "percent_365d": 30}}
    token = {"id": "eth", "attributes": {"name": "Ether", "symbol": "ETH", "icon": None, "market_data": market, "implementations": [{"chain_id": "base", "market_data": {"trading_volumes": {"volume_1d": 5e9}}}], "external_links": [{"type": "website", "name": "Website", "url": "https://ethereum.org/"}, {"type": "x", "name": "Bad", "url": "javascript:1"}]}}
    named = {"address": W1.upper().replace("0X", "0x"), "ens": "anna.eth", "avatar_small": "https://img.example/anna.png"}
    return Site({
        API + "chains/": {"data": [{"id": "ethereum", "attributes": {"name": "Ethereum", "explorer": {"tx_url_format": "https://etherscan.io/tx/{HASH}"}}}, {"id": "base", "attributes": {"name": "Base", "explorer": {}}}]},
        **{f"{API}wallets/{who}/portfolio": portfolio(total) for who, total in [(W1, 9600), (W2, 25.5), (W3, 1)]},
        f"{API}wallets/{W1}/positions/": positions, f"{API}wallets/{W1}/transactions/": transactions, f"{API}wallets/{W1}/pnl": pnl,
        f"{API}wallets/{W1}/charts/day": chart(9650, 9600), f"{API}wallets/{W1}/charts/week": chart(8000, 9600),
        API + "fungibles/": lambda query, *_: {"data": [token] if "e" in query["filter[search_query]"] else []}, API + "fungibles/eth": {"data": token}, API + "fungibles/eth/charts/day": chart(2900, 3000),
        "GET api.ensdata.net/anna.eth": named, f"GET api.ensdata.net/{W1}": named,
    })


def test_zerion_web(data):
    with drive(data, "zerion") as port:
        for command, path in [("favorites", "favorites"), ("top-gainers", "explore/top_movers?sort=top_gainers_1d"), ("top-losers", "explore/top_movers?sort=top_losers_1d"), ("market", "explore/top_tokens"),
                              ("top-movers", "explore/top_movers"), ("trending-tokens", "trending"), ("stocks", "stocks"), ("perps", "perps")]:
            assert port.open(command)[1]["mode"] == "no-view" and opened(port)[-1] == "https://app.zerion.io/" + path, command
        port.open("collection", arguments={"collection": " Bored Ape "})
        assert opened(port)[-1] == "https://app.zerion.io/collections/bored-ape"
        port.open("collection", arguments={"collection": "../"}, error="Latin letters")
        assert len(opened(port)) == 9


def test_zerion_wallets(data):
    site = zerion()
    with drive(data, "zerion", site, ["zk_SECRET777"]) as port:
        session, view = port.open("my-wallets")
        assert "API Key Missing" in says(view) and "Open Settings" in [a["title"] for a in view["actions"]]
        session, view = port.open("my-wallets", preferences=ZKEY)
        assert "No Saved Wallets Yet" in says(view)
        assert "Search Web3" in says(press(port, session, "Search Web3"))
        view = port.search(session, "anna.eth")
        assert sections(view) == {"Wallets": ["anna.eth"], "Tokens": ["Ether"]} and row(view, "anna.eth")["subtitle"] == "0xa…a1a1a1" and extras(view, "Ether") == ["$3000.00", "2%"]
        assert "Wallet saved" in notice(press(port, session, "Save Wallet", "anna.eth"))
        assert "Remove Wallet" in buttons(port.now[session], "anna.eth")
        view = back(port, session)
        assert titles(view) == ["anna.eth"], "the list below was loaded again"
        assert extras(view, "anna.eth") == ["$9600.00", "-1% ($50.00)"]
        assert site.sent("/portfolio")[-1][3]["authorization"] == "Basic " + base64.b64encode(b"zk_SECRET777:").decode() and "authorization" not in site.sent("ensdata")[0][3]
        for down, words in [((401, {}), "did not accept"), ((402, {}), "limits how many"), *BROKEN]:
            site.down = down
            assert words in says(press(port, session, "Refresh")), words
        site.down = None
        press(port, session, "Refresh")
        port.search(session, "nobody")
        assert "Nothing Found" in says(port.now[session])
        port.search(session, "")
        view = press(port, session, "Show Performance", "anna.eth")
        assert "$9,600.00" in says(view) and "−0.52% ($50.00)** · Past 24 hours" in says(view) and "Low $9,600.00 · High $9,650.00" in says(view)
        view = press(port, session, "Next Period")
        assert "+20.0% ($1,600.00)** · Past week" in says(view) and "Show 1W ✓" in buttons(view)
        press(port, session, "Copy Total Value")
        assert copied(port) == "$9,600.00"
        back(port, session)
        port.say["response"] = 0
        press(port, session, "Remove Wallet", "anna.eth")
        assert titles(port.now[session]) == ["anna.eth"]
        port.say["response"] = 1
        assert "No Saved Wallets Yet" in says(press(port, session, "Remove Wallet", "anna.eth"))


def test_zerion_wallet_page(data):
    site = zerion()
    with drive(data, "zerion", site, ["zk_SECRET777"]) as port:
        _, view = port.open("address-info", arguments={"account": "nobody"}, preferences=ZKEY)
        assert "Incorrect Address" in says(view)
        session, view = recovers(port, site, "address-info", arguments={"account": W1}, preferences=ZKEY)
        assert titles(view)[0] == "anna.eth" and sections(view) == {"Recent Activity": ["Received", "Sent", "View Full History"], "Aave-v3 · $5000.00": ["Ether", "USD Coin"], "Wallet · $4600.00": ["Ether", "USD Coin"]}
        own = [item for item in items(view) if item["title"] == "Ether"][1]
        assert [e["text"] for e in own["accessories"]] == ["1.50 ETH", "$4500.00", "2% ($88.24)", "2 networks"] and own["subtitle"] == ""
        assert extras(view, "Ether")[-1] == "Ethereum" and row(view, "Ether")["subtitle"] == "deposit"
        assert choices(view) == ["All Networks", "Ethereum", "Base"]
        view = choose(port, session, "base")
        assert sections(view)["Wallet · $1600.00"] == ["Ether", "USD Coin"] and "No activity yet" in titles(view) and site.sent("/positions/")[-1][1]["filter[chain_ids]"] == "base"
        view = press(port, session, "Show Details", "Ether")
        assert site.sent("/pnl")[-1][1]["filter[fungible_implementations]"] == "base:0xc0"
        seen = facts(view)
        assert seen | {"Market Cap": "$360B", "24h Volume": "$5B", "Circulating Supply": "120M", "Balance": "0.5 ETH", "Value": "$1,500.00", "Chain": "Base", "Total Gain": "+$500.00 (+50.0%)", "Realized": "−$100.00", "Avg. Buy Price": "$2,000.00"} == seen, seen
        assert seen["Price Change"] == "1D +2.0% · 30D −10.0% · 1Y +30.0%" and "# $3,000.00" in says(view) and "+2.0% ($58.82)" in says(view)
        assert [n["props"]["target"] for n in nodes(view["root"]) if n["type"] == "Detail.Metadata.Link"] == ["https://ethereum.org/"]
        press(port, session, "Open in Zerion Web App")
        assert opened(port) == [f"https://app.zerion.io/tokens/eth?address={W1}"]
        site.table[f"{API}wallets/{W1}/pnl"] = DOWN
        assert facts(press(port, session, "Refresh"))["PnL"] == "PnL unavailable"
        session, view = port.open("address-info", arguments={"account": "anna.eth"}, preferences=ZKEY)
        assert dropdown(view)["props"]["value"] == "base", "the network is remembered"
        choose(port, session, "all")
        port.search(session, "usd coin")
        assert len(items(port.now[session])) == 2


def test_zerion_history(data):
    site = zerion()
    with drive(data, "zerion", site, ["zk_SECRET777"]) as port:
        session, view = port.open("address-info", arguments={"account": W1}, preferences=ZKEY)
        assert extras(view, "Received")[:2] == ["+0.5 ETH", "$1,500.00"] and extras(view, "Sent")[0] == "Failed" and row(view, "Sent")["subtitle"] == "to 0xb2b2…b2b2"
        view = press(port, session, "Show Details", "Received")
        assert facts(view) | {"Received": "+0.5 ETH · $1,500.00", "Fee": "0.001 ETH · $3.00", "Chain": "Ethereum", "Block": "5"} == facts(view)
        back(port, session)
        view = press(port, session, "View Full History", "View Full History")
        assert len(items(view)) == 20 and view["root"]["props"]["pagination"]["hasMore"] and sum(len(rows) for rows in sections(view).values()) == 20
        view = more(port, session)
        assert len(items(view)) == 21 and titles(view)[-1] == "Minted" and not view["root"]["props"]["pagination"]["hasMore"]
        view = press(port, session, "Show Details", "Received")
        assert view["root"]["props"]["isShowingDetail"] and facts(view, "Received")["Nonce"] == "1" and extras(view, "Received") == ["+0.5 ETH"]
        press(port, session, "Open in Explorer", "Received")
        press(port, session, "Copy Counterparty Address", "Received")
        assert opened(port) == [f"https://etherscan.io/tx/0x{1:064x}"] and copied(port) == W2
        assert titles(port.search(session, "failed sent")) == [] and titles(port.search(session, "minted")) == ["Minted"]
        port.search(session, "")
        assert "No Activity" in says(choose(port, session, "base"))
        choose(port, session, "all")
        site.down = DOWN
        more(port, session, error="HTTP 503")
        assert len(items(port.now[session])) == 20, "a page that fails leaves the others"
        site.down = None
        assert len(items(more(port, session))) == 21, "and can be asked for again"


def test_zerion_search(data):
    site = zerion()
    with drive(data, "zerion", site, ["zk_SECRET777"]) as port:
        session, view = recovers(port, site, "find-token-or-address", arguments={"query": "ether"}, preferences=ZKEY)
        assert sections(view) == {"Tokens": ["Ether"]}
        view = press(port, session, "Show Details", "Ether")
        assert "Balance" not in facts(view) and facts(view)["Market Cap"] == "$360B" and not site.sent("/pnl")
        back(port, session)
        assert "Nothing Found" in says(port.search(session, "xyz"))
        view = port.search(session, W3)
        assert titles(view)[0] == "9Wz…YtAWWM"
        press(port, session, "Open in Zerion Web App", "9Wz…YtAWWM")
        assert opened(port) == [f"https://app.zerion.io/{W3}"]


def trays(port):
    return told(port, "host.tray.set")


def click(port, title):
    menu = trays(port)[-1]
    entry = next(e for e in menu["items"] if e["title"] == title)
    port.request("background.event", resourceId=menu["resourceId"], actionId=entry["id"])


def entries(port):
    return [entry["title"] for entry in trays(port)[-1]["items"]]


def test_zerion_menu_bar(data):
    site = zerion()
    with drive(data, "zerion", site, ["zk_SECRET777"]) as port:
        port.open("menu-bar-wallet", error="Create a free API key")
        assert not trays(port)
        _, reply = port.open("menu-bar-wallet", preferences=ZKEY)
        assert "Zerion is now in the" in notice(reply) and trays(port)[-1]["title"] == "No Address Selected" and "No Saved Addresses" in entries(port)
        session, _ = port.open("find-token-or-address", arguments={"query": W1}, preferences=ZKEY)
        press(port, session, "Save Wallet", "anna.eth")
        port.search(session, W2)
        press(port, session, "Save Wallet", "0xb…b2b2b2")
        until(port, lambda: "0xb2b…b2b2b2" in entries(port))
        click(port, "anna.eth")
        until(port, lambda: trays(port)[-1]["title"] == "$9600.00")
        assert trays(port)[-1]["tooltip"] == "Zerion: $9600.00" and next(e for e in trays(port)[-1]["items"] if e["title"] == "anna.eth")["checked"] is True
        click(port, "Open Zerion in Browser")
        until(port, lambda: opened(port))
        assert opened(port)[0].startswith("https://app.zerion.io")
        site.down = DOWN
        time.sleep(0.4)
        click(port, "Refresh Now")
        until(port, lambda: trays(port)[-1]["title"] == "⚠")
        assert any("HTTP 503" in title for title in entries(port)) and "No Address" in entries(port), "another wallet can still be chosen"
        site.down = None
        session, _ = port.open("my-wallets", preferences=ZKEY)
        assert "Remove from Menu Bar" in buttons(port.now[session], "anna.eth")
        press(port, session, "Select for Menu Bar", "0xb2b…b2b2b2")
        until(port, lambda: trays(port)[-1]["title"] == "$25.50")
        press(port, session, "Remove Wallet", "0xb2b…b2b2b2")
        until(port, lambda: trays(port)[-1]["title"] == "No Address Selected")
        press(port, session, "Select for Menu Bar", "anna.eth")
        until(port, lambda: trays(port)[-1]["title"] == "$9600.00")
    with drive(data, "zerion", site, ["zk_SECRET777"]) as port:
        port.request("background.activate", key="menu-bar-wallet", data={})
        until(port, lambda: trays(port))
        assert trays(port)[-1]["title"] == "$9600.00", "the key is kept"
        time.sleep(0.4)
        click(port, "Remove This Item")
        until(port, lambda: told(port, "host.tray.remove"))
        assert told(port, "host.background.release") == [{"key": "menu-bar-wallet"}]


if __name__ == "__main__":
    run(globals())
