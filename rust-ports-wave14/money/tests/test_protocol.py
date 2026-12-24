"""Protocol tests for the money lane. Run through tools/verify.py.

Every request goes to a local server, so nothing here can reach a real account.
"""
from contextlib import contextmanager
from datetime import date, datetime, timedelta, timezone
import json
from pathlib import Path
import sys
from urllib.parse import parse_qsl, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
TODAY = datetime.now(timezone.utc).date()
SECRET = "secret-key-0451"


# --- helpers --------------------------------------------------------------------------------

class Site:
    """Canned answers by "host/path": JSON data, a finished (status, body), or a function of the
    query and the sent JSON. `down` answers everything instead; `allowed` checks the login."""

    def __init__(self, table, allowed=lambda query, headers: True, refusal=(401, {"error": "no"})):
        self.table, self.allowed, self.refusal = table, allowed, refusal
        self.down, self.asked, self.sent = None, [], []

    def __call__(self, method, host, path, query, headers, body):
        key, query = host + unquote(path), dict(parse_qsl(query, keep_blank_values=True))
        data = json.loads(body) if body else None
        self.asked.append((key, query))
        if method != "GET":
            self.sent.append((key, data))
        if self.down is not None:
            return self.down if isinstance(self.down, tuple) else (self.down, "down")
        if not self.allowed(query, {name.lower(): value for name, value in headers.items()}):
            return self.refusal
        answer = self.table.get(key if method == "GET" else f"{method} {key}")
        if callable(answer):
            answer = answer(query, data)
        if answer is None:
            return 404, {"message": f"no {method} {key}"}
        return answer if isinstance(answer, tuple) else (200, answer)


@contextmanager
def drive(data, slug, site, effects=None):
    """A running extension. Afterwards the key may not be in a view, a host call or a file."""
    say = {"response": 1}
    host = {"host.shell.open": True, "host.clipboard.write": True, "host.settings.open": True,
            "host.dialog.confirm": say, **(effects or {})}
    with web(site) as (origin, _), Port(BINS, LANE, slug, data, host, origin) as port:
        port.say, replies, inner = say, [], port.request

        def request(*args, **params):
            replies.append(inner(*args, **params))
            return replies[-1]

        port.request = request
        yield port
        assert SECRET not in json.dumps([replies, port.calls, port.events]), "The key is visible"
        for file in Path(data).rglob("*"):
            assert not file.is_file() or SECRET.encode() not in file.read_bytes(), "The key is stored"


def props(view):
    return view["root"]["props"]


def shown(view):
    return json.dumps(view["root"], ensure_ascii=False).replace("\\\\", "")


def markdown(view):
    return props(view)["markdown"].replace("\\", "")


def labels(root):
    """The facts beside a Detail or a list item, by title."""
    out = {}
    for n in nodes(root):
        if n["type"].endswith("Metadata.Label"):
            out[n["props"]["title"]] = n["props"]["text"]
        if n["type"].endswith("Metadata.TagList"):
            out[n["props"]["title"]] = [t["props"]["text"] for t in n["children"]]
    return out


def node(view, title):
    return next((n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == title), None) or \
        (_ for _ in ()).throw(AssertionError(f"No {title!r} in {titles(view)}"))


def notes(view, title):
    return [a["text"] for a in node(view, title)["props"]["accessories"]]


def fields(view):
    return {n["props"]["id"]: n["props"] for n in view["root"]["children"] if "id" in n["props"]}


def options(root, kind):
    return [n["props"]["value"] for n in nodes(root) if n["type"] == kind]


def toast(view, style="success"):
    effect = view["effects"][0]
    assert effect["style"] == style, effect
    return effect["title"]


def press(port, session, view, title, item=None, /, **values):
    return port.act(session, action(view, title, node(view, item)["props"] if item else None), **values)


def choose(port, session, view, value):
    dropdown = props(view)["searchBarAccessory"]
    assert value in options(dropdown, "List.Dropdown.Item"), dropdown
    return port.act(session, dropdown["props"]["actionId"], value=value)


def chosen(view):
    return props(view)["searchBarAccessory"]["props"]["value"]


def back(port, session, view):
    return port.act(session, props(view)["backActionId"])


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def copied(port):
    assert port.calls[-1][0] == "host.clipboard.write", port.calls[-1]
    return port.calls[-1][1]["text"]


def opened(port):
    assert port.calls[-1][0] == "host.shell.open", port.calls[-1]
    return next(iter(port.calls[-1][1].values()))


def fails_and_recovers(port, site, command, good, *, preferences=None, arguments=None):
    """Server trouble, a refused request and nonsense are shown; "Refresh" recovers."""
    site.down = 503
    session, view = port.open(command, preferences=preferences, arguments=arguments)
    assert "503" in shown(view), shown(view)
    for trouble, said in [(429, ""), ((200, "<html>"), ""), ((200, "[]"), ""), ((200, "null"), "")]:
        site.down = trouble
        view = press(port, session, view, "Refresh")
        assert good not in shown(view) and said in shown(view), shown(view)
    site.down = None
    view = press(port, session, view, "Refresh")
    assert good in shown(view), shown(view)
    port.dispose(session)


def needs_key(port, site, command, said, preferences=None):
    """Nothing is requested without a key, and the way to the settings is offered."""
    before = len(site.asked)
    session, view = port.open(command, preferences=preferences)
    assert said in shown(view) and len(site.asked) == before, shown(view)
    press(port, session, view, "Open Settings")
    assert port.calls[-1] == ("host.settings.open", {"section": "extensions"}), port.calls[-1]
    port.dispose(session)


def refused_key(port, command, preferences):
    session, view = port.open(command, preferences=preferences)
    assert "does not accept" in shown(view), shown(view)
    action(view, "Open Settings")
    port.dispose(session)


# --- menu bar -------------------------------------------------------------------------------

TRAY = {"host.tray.set": True, "host.tray.remove": True, "host.background.release": {"retained": False},
        "host.background.retain": {"retained": True}}


def menus(port):
    return [params for method, params in port.calls if method == "host.tray.set"]


def entries(menu):
    return [i["title"] for i in menu["items"] if i.get("kind") != "separator"]


def click(port, title, error=None):
    menu = menus(port)[-1]
    entry = next(i for i in menu["items"] if i["title"].startswith(title))
    port.request("background.event", resourceId=menu["resourceId"], actionId=entry["id"], error=error)


def pump_until(port, ready):
    """Serves host calls of background work until `ready` holds for the newest menu."""
    while not (menus(port) and ready(menus(port)[-1])):
        frame = port._frame(20)
        if frame["type"] == "request":
            port._serve(frame)


# --- UniRate --------------------------------------------------------------------------------

UNI = "api.unirateapi.com/api/"
UNI_PREFS = {"api_key": SECRET}


def unirate():
    def rates(query, _):
        table = {"USD": {"EUR": "0.92", "KZT": 512.345678, "BTC": 0.0000105, "BAD": None}, "EUR": {"USD": 1.087}}
        found = table.get(query["from"])
        return {"base": query["from"], "date": "2026-12-23", "rates": found} if found else (404, {"error": "Unknown currency"})

    def convert(query, _):
        return {"result": str(float(query["amount"]) * 2), "date": query.get("date")}

    site = Site({UNI + "rates": rates, UNI + "convert": convert,
                 UNI + "historical/convert": lambda q, _: convert(q, _) if q["date"] != "2020-01-01" else (403, {"error": "Pro"})},
                lambda query, _: query.get("api_key") == SECRET, (401, {"error": "Invalid API key"}))
    return site


def test_unirate_convert(data):
    site = unirate()
    with drive(data, "unirate-currency", site) as port:
        needs_key(port, site, "convert", "Add your UniRate API key")
        refused_key(port, "convert", {"api_key": "wrong"})
        fails_and_recovers(port, site, "convert", "Amount", preferences=UNI_PREFS)

        session, view = port.open("convert", preferences=UNI_PREFS)
        form = fields(view)
        assert (form["from0"]["defaultValue"], form["to0"]["defaultValue"]) == ("USD", "EUR"), form
        assert options(view["root"], "Form.Dropdown.Item")[:4] == ["BTC", "EUR", "KZT", "USD"]
        good = {"amount": "1 234,5", "from0": "USD", "to0": "KZT", "useHistorical": False}
        view = press(port, session, view, "Convert", **good)
        assert toast(view) == "1,234.5000 USD = 2,469.0000 KZT (current rate)", view["effects"]
        assert site.asked[-1] == (UNI + "convert", {"from": "USD", "to": "KZT", "amount": "1234.5", "api_key": SECRET})
        press(port, session, view, "Copy Result")
        assert copied(port) == "2469"

        for bad in ["", "0", "-1", "много", "9" * 400]:
            count = len(site.asked)
            view = press(port, session, view, "Convert", **{**good, "amount": bad})
            assert "amount" in toast(view, "failure")
            assert len(site.asked) == count
        view = press(port, session, view, "Switch Currencies", **good)
        assert (fields(view)["from1"]["defaultValue"], fields(view)["to1"]["defaultValue"]) == ("KZT", "USD")

        # A past day shows a date field; a free key is told what it cannot do.
        view = port.act(session, fields(view)["useHistorical"]["actionId"], value=True)
        assert fields(view)["historicalDate"]["defaultValue"] == date.today().isoformat()
        past = {"amount": "2", "from1": "KZT", "to1": "USD", "useHistorical": True, "historicalDate": "2024-03-15"}
        view = press(port, session, view, "Convert", **past)
        assert "2024-03-15" in toast(view) and site.asked[-1][0] == UNI + "historical/convert"
        view = press(port, session, view, "Convert", **{**past, "historicalDate": "2020-01-01"})
        assert "Pro key" in toast(view, "failure")
        assert "1999" in toast(press(port, session, view, "Convert", **{**past, "historicalDate": "1990-01-01"}), "failure")

        # The last pair is remembered, but a new default in the settings wins.
        _, view = port.open("convert", preferences=UNI_PREFS)
        assert (fields(view)["from0"]["defaultValue"], fields(view)["to0"]["defaultValue"]) == ("KZT", "USD")
        _, view = port.open("convert", preferences={**UNI_PREFS, "default_base": "eur"})
        assert (fields(view)["from0"]["defaultValue"], fields(view)["to0"]["defaultValue"]) == ("EUR", "USD")


def test_unirate_rates(data):
    site = unirate()
    with drive(data, "unirate-currency", site) as port:
        needs_key(port, site, "rates", "Add your UniRate API key")
        fails_and_recovers(port, site, "rates", "KZT", preferences=UNI_PREFS)
        session, view = port.open("rates", preferences={**UNI_PREFS, "decimals": "2"})
        assert titles(view) == ["BTC", "EUR", "KZT"]
        assert [i["subtitle"] for i in items(view)] == ["1 USD = 0.0000105 BTC", "1 USD = 0.92 EUR", "1 USD = 512.35 KZT"]
        assert notes(view, "EUR") == ["2026-12-23"]
        press(port, session, view, "Copy Rate", "KZT")
        assert copied(port) == "512.345678"
        press(port, session, view, "Copy as Text", "KZT")
        assert copied(port) == "1 USD = 512.345678 KZT"
        view = press(port, session, view, "Use EUR as Base", "EUR")
        assert titles(view) == ["USD"] and chosen(view) == "EUR"
        assert "Unknown currency" in toast(port.act(session, props(view)["searchBarAccessory"]["props"]["actionId"], value="XXX"), "failure")
        _, view = port.open("rates", preferences=UNI_PREFS)
        assert chosen(view) == "EUR", "The base is remembered"
        view = choose(port, _, view, "USD")
        assert chosen(view) == "USD"


# --- Metals ---------------------------------------------------------------------------------

METALS = "api.metals.dev/v1/"


def metals():
    def latest(query, _):
        rate = {"SAR": 3.75, "USD": 1}[query["currency"]]
        prices = {"gold": 3110.34768 * rate, "silver": 31.1034768 * rate, "platinum": None}
        return {"status": "success", "currency": query["currency"], "metals": prices, "currencies": {"USD": rate},
                "timestamp": "2026-12-23T10:00:00Z"}

    def series(query, _):
        start, end = date.fromisoformat(query["start_date"]), date.fromisoformat(query["end_date"])
        assert (end - start).days <= 30, query
        days = [start + timedelta(days=n) for n in range((end - start).days + 1)]
        return {"status": "success", "rates": {d.isoformat(): {"metals": {"gold": 3000.0, "silver": 30.0}} for d in days}}

    return Site({METALS + "latest": latest, METALS + "timeseries": series}, lambda query, _: query.get("api_key") == SECRET)


def test_metals_prices(data):
    site, prefs = metals(), {"apiKey": SECRET}
    with drive(data, "metals-prices", site) as port:
        needs_key(port, site, "metals-prices", "Add your metals.dev API key")
        refused_key(port, "metals-prices", {"apiKey": "wrong"})
        site.down = (200, {"status": "failure", "error_message": f"Quota for {SECRET} is over"})
        session, view = port.open("metals-prices", preferences=prefs)
        assert "Quota for *** is over" in shown(view), shown(view)
        port.dispose(session)
        fails_and_recovers(port, site, "metals-prices", "SAR 375.00", preferences=prefs)

        # Everything is stored now, so opening again costs nothing.
        site.asked.clear()
        session, view = port.open("metals-prices", preferences=prefs)
        assert site.asked == [] and chosen(view) == "gold:24K"
        assert titles(view) == ["24K", "22K", "21K", "18K", "1 Month", "3 Months", "6 Months", "1 Year"]
        assert notes(view, "24K") == ["+SAR 13.30 (+3.68%)", "SAR 375.00"] and notes(view, "18K") == ["SAR 281.25"]
        assert notes(view, "1 Month") == ["SAR 361.70"] and node(view, "1 Month")["props"]["subtitle"] == "From 30 daily closes"
        press(port, session, view, "Copy Price", "18K")
        assert copied(port) == "Gold today (18K): 281.25 SAR per gram"
        press(port, session, view, "Get an API Key", "24K")
        assert opened(port) == "https://metals.dev/pricing"

        # Three months need two more requests. The second one fails first: the first part is kept.
        good = site.table[METALS + "timeseries"]
        site.table[METALS + "timeseries"] = lambda q, _: good(q, _) if len(site.asked) == 1 else (500, "down")
        view = press(port, session, view, "Load 3 Months (2 requests)", "3 Months")
        assert "Loaded 1 of 2 parts" in toast(view, "failure"), view["effects"]
        site.table[METALS + "timeseries"] = good
        view = press(port, session, view, "Load 3 Months (1 request)", "3 Months")
        assert "with 1 request" in toast(view) and len(site.asked) == 3, site.asked
        assert node(view, "3 Months")["props"]["subtitle"] == "From 90 daily closes"

        # Silver was in the same answers. Its choice is remembered; platinum has no price today.
        view = choose(port, session, view, "silver:925")
        assert notes(view, "925") == ["SAR 3.469"] and notes(view, "3 Months") == ["SAR 3.346"]
        view = choose(port, session, view, "platinum:950")
        assert titles(view)[0] == "No platinum price"
        site.asked.clear()
        _, view = port.open("metals-prices", preferences={**prefs, "currency": "USD"})
        assert chosen(view) == "platinum:950" and [key for key, _ in site.asked] == [METALS + "latest"]
        view = choose(port, _, view, "gold:24K")
        assert notes(view, "24K")[-1] == "$100.00"

        # Without history the prices are still there.
        site.table[METALS + "timeseries"] = (500, "down")
        for file in Path(data).rglob("*"):
            if file.is_file() and b'"synced"' in file.read_bytes():
                stored = json.loads(file.read_text(encoding="utf-8"))
                yesterday = (TODAY - timedelta(days=1)).isoformat()
                stored["series"] = {day: row for day, row in stored["series"].items() if day < yesterday}
                stored["synced"] = 0
                file.write_text(json.dumps(stored), encoding="utf-8")
        _, view = port.open("metals-prices", preferences=prefs)
        assert "SAR 375.00" in shown(view) and "History not updated" in shown(view), shown(view)


# --- DolarCripto ----------------------------------------------------------------------------

def dolar():
    bond = {"al30": {"24hs": {"price": 1500.7}}}
    return Site({
        "criptoya.com/api/dolar": {"ahorro": {"ask": 1655}, "blue": {"ask": 1705.9}, "mep": bond, "ccl": bond},
        "criptoya.com/api/binancep2p/usdt/ars/0.1": {"ask": 1754.2},
        "api.coingecko.com/api/v3/simple/price": {"bitcoin": {"usd": 47000}, "ethereum": {"usd": 2900.4}},
    })


def test_dolar_index(data):
    site = dolar()
    with drive(data, "dolar-cripto-ar", site, TRAY) as port:
        # Without any price the menu says so instead of inventing one.
        site.down = 503
        _, reply = port.open("index")
        assert "no pudo obtener" in json.dumps(reply, ensure_ascii=False), reply
        menu = menus(port)[0]
        assert menu["title"] == "sin datos" and "No se pudo actualizar: Oficial" in " ".join(entries(menu)), menu
        assert ("host.background.retain", {"key": "index", "durable": True, "data": {}}) in port.calls

        # It refreshes by itself once the service is back.
        site.down = None
        pump_until(port, lambda m: m["title"] == "$1.705")
        menu = menus(port)[-1]
        found = entries(menu)
        for line in ["Oficial: $1.655", "Blue: $1.705", "MEP: $1.500", "BTC: US$47.000", "ETH: US$2.900", "USDT: $1.754"]:
            assert line in found, found
        assert [i["title"] for i in menu["items"] if i.get("checked")] == ["Blue: $1.705"]
        assert menu["tooltip"] == "Blue: $1.705" and "No se pudo" not in " ".join(found)

        click(port, "BTC")
        pump_until(port, lambda m: m["title"] == "US$47.000")

        # One source fails: its last price stays and is named.
        site.table["criptoya.com/api/dolar"] = (500, "down")
        site.table["api.coingecko.com/api/v3/simple/price"] = {"bitcoin": {"usd": 48000}, "ethereum": {"usd": 2900}}
        click(port, "Actualizar ahora")
        pump_until(port, lambda m: m["title"] == "US$48.000")
        found = entries(menus(port)[-1])
        assert "Blue: $1.705" in found and "No se pudo actualizar: Oficial, Blue, MEP, CCL" in found, found
        click(port, "Quitar de la barra")
        assert port.calls[-1] == ("host.tray.remove", {"resourceId": "index"}), port.calls[-1]
        port.request("background.event", resourceId="index", actionId="m1-1", error="no longer available")

    # After a restart of the app the item comes back with the chosen price.
    with drive(data, "dolar-cripto-ar", dolar(), TRAY) as port:
        port.request("background.activate", key="other", data={}, error="Unknown")
        assert port.request("background.activate", key="index", data={}) is True
        pump_until(port, lambda m: m["title"].startswith("US$4"))


def test_dolar_without_lease(data):
    with drive(data, "dolar-cripto-ar", dolar(), {**TRAY, "host.background.retain": {"retained": False}}) as port:
        port.open("index", error="could not keep the menu")
        assert port.calls[-1][0] == "host.tray.remove", port.calls[-1]


# --- RAM Prices -----------------------------------------------------------------------------

RAM = "ramradar.app/api/market-trends"


def ram():
    def points(price):
        return [{"date": (TODAY - timedelta(days=n)).isoformat(), "avgPricePerGb": price - n, "productCount": 40 + n} for n in range(20)]
    return Site({RAM: {"ddr4": points(50), "ddr5": points(100), "range": "30d"}})


def test_ram_show_market_trends(data):
    site = ram()
    with drive(data, "ram-prices", site, TRAY) as port:
        fails_and_recovers(port, site, "show-market-trends", "$100.00/GB")
        count = len(site.asked)
        session, view = port.open("show-market-trends")
        assert len(site.asked) == count, "The answer is kept for an hour"
        assert titles(view) == ["DDR5", "DDR4"] and notes(view, "DDR5")[:2] == ["+1.01%", "40 products"]
        view = press(port, session, view, "Show Details", "DDR4")
        assert props(view)["isShowingDetail"] is True
        side = node(view, "DDR4")["children"][0]
        assert labels(side)["Change to the Day Before"] == "+2.04%"
        assert "data:image/svg+xml;base64," in side["props"]["markdown"] and side["props"]["markdown"].count("| $") == 10
        view = press(port, session, view, "Hide Details", "DDR4")
        press(port, session, view, "Copy Price", "DDR5")
        assert copied(port) == "$100.00/GB"
        press(port, session, view, "Open RAM Radar", "DDR5")
        assert opened(port).startswith("https://ramradar.app")
        # The old prices stay when a refresh fails.
        site.down = 500
        view = press(port, session, view, "Refresh", "DDR5")
        assert "$100.00/GB" in shown(view) and "Saved prices" in shown(view)


def test_ram_menu(data):
    site = ram()
    site.down = 503
    with drive(data, "ram-prices", site, TRAY) as port:
        port.open("market-trends-menu-bar")
        assert "503" in menus(port)[0]["tooltip"], menus(port)[0]
        site.down = None
        pump_until(port, lambda m: m["title"] == "DDR5 $100.00/GB · DDR4 $50.00/GB")
        first = menus(port)[-1]["items"][0]
        assert first["commandName"] == "show-market-trends" and first["title"] == "DDR5 $100.00/GB (+1.01%)", first
        site.down = 500
        pump_until(port, lambda m: "Not updated" in " ".join(entries(m)))
        site.down = None
        click(port, "Refresh Now")
        pump_until(port, lambda m: "Not updated" not in " ".join(entries(m)))
        click(port, "Remove This Item")
        assert port.calls[-1][0] == "host.tray.remove"
    with drive(data, "ram-prices", ram(), TRAY) as port:
        port.request("background.activate", key="market-trends-menu-bar", data={})
        pump_until(port, lambda m: m["title"].startswith("DDR5 $100"))


# --- Zacks ----------------------------------------------------------------------------------

def zacks():
    def quote(query, _):
        symbol = query["t"]
        if symbol not in ("AAPL", "BRK.B"):
            return {"error": "true", "reason": "Invalid ticker"}
        ranked = {"zacks_rank": "3", "zacks_rank_text": "Hold"} if symbol == "AAPL" else {"zacks_rank": "NA"}
        return {symbol: {**ranked, "name": f"{symbol} Inc.", "last": "342.43", "net_change": "-.89", "percent_net_change": "-.2605844117",
                         "previous_close": "343.32", "updated": "Dec 23, 2026 04:00 PM", "SUNGARD_OPEN": "113.5", "dividend_yield": ".32",
                         "source": {"sungard": {"open": "342.47", "market_cap": "4976255082260", "pe_ratio": "36.16", "earnings": "8.81",
                                                "yrlow": "243.42", "yrhigh": "360.83", "dividend": ".27"}}}}

    def search(query, _):
        if query["q"] == "нет":
            return {"quotes": []}
        return {"quotes": [{"symbol": "AAPL", "quoteType": "EQUITY", "longname": "Apple Inc.", "exchDisp": "NASDAQ"},
                           {"symbol": "BRK-B", "quoteType": "EQUITY", "shortname": "Berkshire"}, {"symbol": "BTC-USD", "quoteType": "CRYPTOCURRENCY"}]}

    return Site({"quote-feed.zacks.com/index": quote, "query1.finance.yahoo.com/v1/finance/search": search})


def test_zacks_search(data):
    site = zacks()
    with drive(data, "zacks-stock-ranking", site) as port:
        session, view = port.open("zacks-search")
        assert "Search for a Stock" in shown(view) and site.asked == []
        site.down = 503
        view = port.search(session, "apple")
        assert "503" in shown(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["AAPL", "BRK.B"] and notes(view, "AAPL") == ["NASDAQ"]
        press(port, session, view, "Copy Ticker", "BRK.B")
        assert copied(port) == "BRK.B"
        assert "No Results" in shown(port.search(session, "нет"))
        view = press(port, session, port.search(session, "berk"), "View Stock Details", "BRK.B")
        assert labels(view["root"])["Zacks Rank"] == ["Not ranked"]
        assert titles(back(port, session, view)) == ["AAPL", "BRK.B"]
        assert "Search for a Stock" in shown(port.search(session, ""))


def test_zacks_quick_and_recents(data):
    site = zacks()
    with drive(data, "zacks-stock-ranking", site) as port:
        _, view = port.open("zacks-recents")
        assert "No Recent Stocks" in shown(view)
        fails_and_recovers(port, site, "zacks-quick", "AAPL Inc.", arguments={"ticker": " aapl "})
        session, view = port.open("zacks-quick", arguments={"ticker": "$aapl"})
        text, facts = markdown(view), labels(view["root"])
        assert "$342.43" in text and "-$0.89 (-0.26%)" in text and "| Open | $342.47 |" in text and "| Market Cap | $5.0T |" in text, text
        assert facts["Zacks Rank"] == ["3 - Hold"] and facts["Yield"] == "0.32%", facts
        press(port, session, view, "Copy Price")
        assert copied(port) == "$342.43"
        press(port, session, view, "Open on Zacks.com")
        assert opened(port) == "https://www.zacks.com/stock/quote/AAPL"
        for ticker, said in [("", "Enter a ticker"), ("  ", "Enter a ticker"), ("яблоко", "not a ticker"), ("A" * 5000, "not a ticker"), ("ZZZZ", "no data for ZZZZ")]:
            assert said in shown(port.open("zacks-quick", arguments={"ticker": ticker})[1]), ticker
        port.open("zacks-quick", arguments={"ticker": "BRK-B"})

        # Newest first, only real stocks, with current prices when they load.
        session, view = port.open("zacks-recents")
        assert titles(view) == ["BRK.B", "AAPL"] and notes(view, "AAPL") == ["$342.43", "-0.26%", "Rank 3 - Hold", "just now"]
        site.down = 500
        view = press(port, session, view, "Refresh", "AAPL")
        assert titles(view) == ["BRK.B", "AAPL"] and "quotes are missing" in shown(view)
        view = press(port, session, view, "Remove from Recents", "BRK.B")
        assert toast(view) == "Removed BRK.B" and titles(view) == ["AAPL"]
        port.say["response"] = 0
        view = press(port, session, view, "Clear All Recents", "AAPL")
        assert titles(view) == ["AAPL"] and port.calls[-1][0] == "host.dialog.confirm"
        port.say["response"] = 1
        assert "No Recent Stocks" in shown(press(port, session, view, "Clear All Recents", "AAPL"))
        assert "No Recent Stocks" in shown(port.open("zacks-recents")[1])


# --- Kalshi ---------------------------------------------------------------------------------

KALSHI = "api.elections.kalshi.com/"


def kalshi():
    def event(ticker, title, category, volume, markets):
        return {"event_ticker": ticker, "series_ticker": ticker.split("-")[0], "series_title": title, "event_title": title,
                "event_subtitle": "In 2028", "category": category, "total_volume": volume, "total_market_count": len(markets),
                "product_metadata": {"custom_image_url": "javascript:alert(1)"}, "markets": markets}

    def option(ticker, name, ask, volume):
        return {"ticker": ticker, "yes_subtitle": name, "yes_ask_dollars": ask, "yes_bid_dollars": "0.2300", "last_price_dollars": "0.2300",
                "previous_price_dollars": "0.2100", "volume": volume, "close_ts": "2028-11-07T15:00:00Z",
                "image_url_dark_mode": f"https://assets.kalshi.com/{ticker}.webp"}

    events = [event("KXPRES-28", "President | 2028", "Elections", 5000, [option("KXPRES-28-A", "Анна *A*", "0.2400", 10), option("KXPRES-28-B", "Boris", "0.0050", 90)]),
              event("KXNBA-26", "NBA champion", "Sports", 9000, [option("KXNBA-26-LAL", "Lakers", "0.5000", 7)])]
    rare = event("KXRARE-1", "Rare event", "Climate", 1, [option("KXRARE-1-X", "Yes", "0.1000", 1)])

    def search(query, _):
        words = query.get("query", "").lower()
        if query["status"] == "settled":
            return {"current_page": [event("KXOLD-1", "Old event", "Sports", 3, [{"ticker": "KXOLD-1-X", "result": "yes", "volume": 2}])]}
        if "rare" in words:
            return {"current_page": [rare]}
        return {"current_page": [e for e in events if not words or "nba" in words and e["category"] == "Sports" or words == e["event_ticker"].lower()]}

    candle = {"yes_bid": {"close_dollars": "0.2"}, "yes_ask": {"close_dollars": "0.3"}}
    api = KALSHI + "trade-api/v2/"
    return Site({
        KALSHI + "v1/search/series": search,
        **{f"{api}markets/{m}": {"market": {"rules_primary": f"Rules of {m}", "rules_secondary": ""}} for m in ("KXPRES-28-A", "KXPRES-28-B", "KXNBA-26-LAL", "KXRARE-1-X")},
        f"{api}series/KXPRES/markets/KXPRES-28-B/candlesticks": {"candlesticks": [candle, candle]},
        f"{api}series/KXPRES/markets/KXPRES-28-A/candlesticks": (500, "down"),
    })


def test_kalshi_search_markets(data):
    site = kalshi()
    with drive(data, "kalshi", site) as port:
        fails_and_recovers(port, site, "search-markets", "NBA champion")
        session, view = port.open("search-markets")
        assert site.asked[-1][1]["order_by"] == "event-volume" and titles(view) == ["NBA champion", "President | 2028"]
        assert node(view, "President | 2028")["props"]["icon"] == "\U0001f5f3", "Only web pictures are used"
        press(port, session, view, "Open in Kalshi", "President | 2028")
        assert opened(port) == "https://kalshi.com/markets/kxpres/president-2028/kxpres-28"
        press(port, session, view, "Copy Event Ticker", "NBA champion")
        assert copied(port) == "KXNBA-26"

        # Options: their own volume, cents, rules of the first.
        view = press(port, session, view, "View Markets", "President | 2028")
        assert titles(view) == ["President | 2028", "Boris", "Анна *A*"], titles(view)
        assert notes(view, "Boris") == ["0.5¢", "90"] and notes(view, "Анна *A*") == ["24¢", "10"]
        side = node(view, "Анна *A*")["children"][0]["props"]["markdown"].replace("\\", "")
        assert "| No | 77¢ |" in side and "| Change | +2¢ |" in side and "Rules of" not in side, side
        assert "Rules of KXPRES-28-B" in node(view, "Boris")["children"][0]["props"]["markdown"].replace("\\", "")
        assert "image/svg" not in shown(view)
        assert titles(port.search(session, "анна")) == ["Анна *A*"]
        view = port.search(session, "")
        rules = press(port, session, view, "View Rules", "Анна *A*")
        assert "Rules of KXPRES-28-A" in markdown(rules)
        view = back(port, session, rules)
        press(port, session, view, "Open in Kalshi", "Boris")
        assert opened(port).endswith("/kxpres-28?op_market_ticker=KXPRES-28-B")
        view = press(port, session, view, "Favorite Option", "Boris")
        assert toast(view) == "Added to favorites" and notes(view, "Boris")[0] == "★"
        site.down = 500
        view = press(port, session, view, "Refresh", "Boris")
        assert "500" in shown(view) and titles(view)[1] == "Boris"
        site.down = None
        press(port, session, view, "Change Detail View", "Boris")
        assert port.calls[-1][0] == "host.settings.open"

        # The event of a favorite option moves to the top.
        view = back(port, session, press(port, session, view, "Refresh", "Boris"))
        assert titles(view, "List.Section") == ["Favorites", "Active Markets by Volume"] and titles(view)[0] == "President | 2028"
        view = port.search(session, "nba")
        assert titles(view) == ["NBA champion"] and site.asked[-1][1]["query"] == "nba"
        assert "No markets found" in shown(port.search(session, "🤷" * 200))


def test_kalshi_filters(data):
    site = kalshi()
    with drive(data, "kalshi", site) as port:
        prefs = {"detailView": "advanced", "favoriteTopics": " president , Rare,,"}
        session, view = port.open("search-markets", preferences=prefs)
        assert titles(view)[0] == "President | 2028" and options(props(view)["searchBarAccessory"], "List.Dropdown.Item")[:3] == ["president", "Rare", "All"]
        view = press(port, session, view, "View Markets", "President | 2028")
        about = node(view, "President | 2028")["children"][0]["props"]["markdown"]
        assert "image/svg" in about and "Boris: 25¢" in about and "Анна" not in about.split("| Field")[0], about
        view = back(port, session, view)

        view = choose(port, session, view, "Sports")
        assert "nba" in site.asked[-1][1]["query"] and titles(view) == ["NBA champion"]
        view = press(port, session, view, "Favorite Filter", "NBA champion")
        assert options(props(view)["searchBarAccessory"], "List.Dropdown.Item")[0] == "Sports"
        view = press(port, session, view, "Favorite Event", "NBA champion")
        view = press(port, session, view, "Remove Favorite Event", "NBA champion")
        assert toast(view) == "Removed from favorites"

        # A favorite that is not among the most traded is looked up.
        view = choose(port, session, view, "Favorites")
        assert titles(view) == ["President | 2028", "Rare event"], titles(view)
        assert titles(port.search(session, "rare")) == ["Rare event"]
        assert "No favorites" in shown(port.search(session, "нет такого"))
        view = choose(port, session, port.search(session, ""), "Resolved")
        assert site.asked[-1][1]["status"] == "settled"
        view = press(port, session, view, "View Markets", "Old event")
        assert notes(view, "KXOLD-1-X") == ["YES", "2"]
        view = choose(port, session, back(port, session, view), "Stats")
        assert titles(view) == ["Sports", "Elections"] and notes(view, "Sports") == ["9,000", "1 markets"]
        assert "| Elections | ██████████ | 5,000 | 2 |" in markdown(press(port, session, view, "View Heatmap", "Sports"))


# --- MemRadar -------------------------------------------------------------------------------

MEM = "memradar.com/data/raycast-v1-"
CREDIT = "Price history is sourced from Keepa"


def memradar(generated=TODAY.isoformat()):
    def product(n, **extra):
        return {"sku": f"SKU{n}", "name": f"Drive {n}", "category": "ssd", "url": f"https://memradar.com/ssd/{n}/", "price_usd": 10 + n, "tracked_days": 5, **extra}
    ram_kit = product(0, name="Trident Z5 64GB", brand="G.Skill", category="ram", price_usd=150, all_time_low={"price_usd": 100, "date": "2024-11-23"},
                      avg_90d_usd=160.5, buy_state="good", history_monthly=[[f"{2020 + n // 12}-{n % 12 + 1:02}", 100 + n] for n in range(40)])
    common = {"generated": generated, "notice": "Not a live feed.", "attribution": CREDIT}
    segment = {"segment": "ddr5", "label": "DDR5 memory", "periods": {"1m": {"pct_change": -7.6, "product_count": 74}, "1y": {"pct_change": 40.7, "product_count": 57}},
               "median_price_usd": 584.5, "median_usd_per_gb": 19.41}
    return Site({MEM + "products.json": {**common, "products": [ram_kit, *(product(n) for n in range(1, 151))]},
                 MEM + "market.json": {**common, "computed_at": "2026-12-23T08:21:14+00:00", "method": "Every figure is a median.",
                                       "source": "https://memradar.com/price-index/", "segments": [segment]}})


def test_memradar_search_memory_prices(data):
    site = memradar()
    with drive(data, "memradar", site) as port:
        fails_and_recovers(port, site, "search-memory-prices", "Trident Z5 64GB")
        count = len(site.asked)
        session, view = port.open("search-memory-prices")
        assert len(site.asked) == count and len(items(view)) == 100 and props(view)["pagination"]["hasMore"]
        view = more(port, session)
        assert len(items(view)) == 151 and not props(view)["pagination"]["hasMore"]
        view = port.search(session, "64gb TRIDENT")
        assert titles(view) == ["Trident Z5 64GB"] and "$150.00" in notes(view, "Trident Z5 64GB")[0]
        assert "No products match" in shown(port.search(session, "память 💾"))
        view = port.search(session, "sku0")

        side = node(press(port, session, view, "Show Side Pane", "Trident Z5 64GB"), "Trident Z5 64GB")["children"][0]
        facts = labels(side)
        assert facts["All-Time Low"] == "$100.00 on Nov 23, 2024" and facts["Compared to the Low"] == "50% above" and facts["Buy State"] == ["Good time to buy"]
        assert CREDIT in side["props"]["markdown"], "The credit is part of the data's license"
        view = press(port, session, port.search(session, "sku0"), "Show Price History", "Trident Z5 64GB")
        text = markdown(view)
        assert CREDIT in text and "| 2020 | $100.00 | $111.00 | $111.00 |" in text and "| Apr 2023 | $139.00 |" in text and "image/svg" in text, text
        press(port, session, view, "Copy All-Time Low")
        assert copied(port) == "$100.00"
        press(port, session, view, "Open on MemRadar")
        assert opened(port) == "https://memradar.com/ssd/0/"
        back(port, session, view)
        view = choose(port, session, port.search(session, ""), "ram")
        assert titles(view) == ["Trident Z5 64GB"]
        assert chosen(port.open("search-memory-prices")[1]) == "ram"
        site.down = 500
        view = press(port, session, view, "Refresh", "Trident Z5 64GB")
        assert titles(view) == ["Trident Z5 64GB"] and "Saved data" in shown(view)


def test_memradar_show_market_overview(data):
    site = memradar((TODAY - timedelta(days=9)).isoformat())
    with drive(data, "memradar", site) as port:
        fails_and_recovers(port, site, "show-market-overview", "DDR5 memory")
        session, view = port.open("show-market-overview")
        facts = labels(node(view, "DDR5 memory")["children"][0])
        assert facts["1 Month"] == "↓ -7.6% · 74 products" and "3 Months" not in facts and "9 days old" in facts["Warning"], facts
        assert "9 days old" in titles(view, "List.Section")[0] and CREDIT in shown(view) and notes(view, "DDR5 memory") == ["+40.7%"]
        press(port, session, view, "Copy Figure", "DDR5 memory")
        assert copied(port).startswith("DDR5 memory · +40.7% in a year (57 products) · median $584.50 · $19.41/GB · MemRadar, ")
        press(port, session, view, "Open Price Index", "DDR5 memory")
        assert opened(port) == "https://memradar.com/price-index/"


# --- TrustMRR -------------------------------------------------------------------------------

MRR = "trustmrr.com/api/v1/startups"
MRR_PREFS = {"apiKey": SECRET}


def trustmrr():
    def startup(n):
        return {"slug": f"s{n}", "name": f"Стартап {n}" if n == 1 else f"Startup {n}", "icon": None, "website": f"https://s{n}.example",
                "category": "SaaS", "country": "KZ", "revenue": {"last30Days": 1000050 - n, "mrr": 90000, "total": None}, "onSale": n % 2 == 1}

    def listing(query, _):
        page = int(query["page"])
        first = 1 if page == 1 else 10  # the order shifted by one between the pages
        return {"data": [startup(n) for n in range(first, first + 10)] if page < 3 else [], "meta": {"total": 1234, "hasMore": page < 2}}

    detail = {**startup(1), "description": "Makes [things](x) 🚀", "growth30d": 12.345, "profitMarginLast30Days": 80, "askingPrice": 5000000,
              "paymentProvider": "stripe", "isMerchantOfRecord": False, "customers": 1500, "activeSubscriptions": 20,
              "techStack": [{"slug": "nextjs", "category": "framework"}], "cofounders": [{"xHandle": "ada", "xName": "Ada"}, {"xHandle": "bob", "xName": None}]}
    return Site({MRR: listing, f"{MRR}/s1": {"data": detail}}, lambda _, headers: headers.get("authorization") == f"Bearer {SECRET}")


def test_trustmrr_list_startups(data):
    site = trustmrr()
    with drive(data, "trustmrr", site) as port:
        needs_key(port, site, "list-startups", "Add your TrustMRR API key")
        refused_key(port, "list-startups", {"apiKey": "wrong"})
        fails_and_recovers(port, site, "list-startups", "Стартап 1", preferences=MRR_PREFS)
        count = len(site.asked)
        session, view = port.open("list-startups", preferences=MRR_PREFS)
        assert len(site.asked) == count, "Answers are kept because only ten requests a minute are allowed"
        assert len(items(view)) == 10 and notes(view, "Стартап 1") == ["For Sale", "$10,000.49"] and notes(view, "Startup 2") == ["$10,000.48"]
        site.down = 429
        assert "ten requests a minute" in toast(more(port, session), "failure")
        site.down = None
        view = more(port, session)
        assert len(items(view)) == 19 and not props(view)["pagination"]["hasMore"], titles(view)

        view = press(port, session, press(port, session, view, "Sort: Revenue: High to Low", "Startup 2"), "Sort by This", "Best Deal")
        assert site.asked[-1][1]["sort"] == "best-deal" and "Best Deal" in titles(view, "List.Section")[0]
        view = choose(port, session, view, "ai")
        assert site.asked[-1][1] == {"page": "1", "limit": "10", "sort": "best-deal", "category": "ai"}
        _, again = port.open("list-startups", preferences=MRR_PREFS)
        assert chosen(again) == "ai"
        view = press(port, session, view, "Reset Filters", "Startup 2")
        assert chosen(view) == "all" and "High to Low" in titles(view, "List.Section")[0]
        press(port, session, view, "Open Website", "Startup 2")
        assert opened(port).startswith("https://s2.example")
        press(port, session, view, "Copy Slug", "Startup 2")
        assert copied(port) == "s2"
        view = press(port, session, view, "View Details", "Стартап 1")
        assert "Стартап 1" in markdown(view) and len(items(back(port, session, view))) == 10


def test_trustmrr_get_startup(data):
    site = trustmrr()
    with drive(data, "trustmrr", site) as port:
        session, view = port.open("get-startup", preferences=MRR_PREFS)
        for bad in ["", "two words", "https://example.com/x"]:
            view = press(port, session, view, "Get Startup", slug=bad)
            assert "Enter a startup" in toast(view, "failure")
        assert site.asked == []
        view = press(port, session, view, "Get Startup", slug="unknown")
        assert "no startup with this name" in shown(view)
        view = back(port, session, view)
        site.down = 503
        view = press(port, session, view, "Get Startup", slug="https://trustmrr.com/startup/s1?ref=a")
        assert "503" in shown(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        facts, text = labels(view["root"]), markdown(view)
        assert facts["Growth, 30 Days"] == "+12.3%" and facts["Profit Margin"] == "80%" and facts["Asking Price"] == "$50,000" and facts["Revenue, Total"] == "-", facts
        assert "nextjs: framework" in text and "- Ada @ada" in text and "- @bob" in text and "[things](x)" in text, text
        press(port, session, view, "Open on TrustMRR")
        assert opened(port) == "https://trustmrr.com/startup/s1"
        assert "slug" in fields(press(port, session, view, "Search Another Startup"))


# --- Firefly III ----------------------------------------------------------------------------

FIRE = "money.example/firefly/api/v1/"
FIRE_PREFS = {"firefly_url": "http://money.example/firefly/", "firefly_pat": SECRET}


def firefly():
    def account(n, name, kind, balance, **extra):
        return {"id": str(n), "attributes": {"name": name, "type": kind, "active": True, "currency_symbol": "€", "currency_decimal_places": 2, "current_balance": balance, **extra}}

    accounts = [[account(1, "Наличные 💶", "asset", "1234.5", account_role="savingAsset", iban="KZ75")], [account(2, "Shop", "expense", "-10", active=False)]]
    parts = [{"type": "withdrawal", "amount": "12.500", "currency_symbol": "€", "currency_decimal_places": 2, "description": f"Lunch {n}", "date": "2026-12-23T00:00:00+01:00",
              "source_id": "1", "destination_name": "Shop", "category_name": "Food"} for n in (1, 2)]

    def page(rows, number, last):
        return {"data": rows, "meta": {"pagination": {"current_page": number, "total_pages": last}}}

    def transactions(query, _):
        number = int(query["page"])
        return page([{"id": str(90 + number), "attributes": {"transactions": parts}}], number, 2)

    def create(_, sent):
        if sent["transactions"][0]["description"] == "refuse":
            return 422, {"message": "Invalid.", "errors": {"transactions.0.source_id": ["Wrong source."]}}
        return {"data": {"id": "77"}}

    return Site({FIRE + "accounts": lambda q, _: page(accounts[int(q["page"]) - 1], int(q["page"]), 2),
                 FIRE + "accounts/1/transactions": transactions, "POST " + FIRE + "transactions": create,
                 "POST " + FIRE + "accounts": lambda _, sent: {"data": {"id": "3", "attributes": sent}}},
                lambda _, headers: headers.get("authorization") == f"Bearer {SECRET}" and headers.get("accept") == "application/vnd.api+json")


def test_firefly_create_transaction(data):
    site = firefly()
    with drive(data, "firefly-iii", site) as port:
        needs_key(port, site, "create-transaction", "personal access token")
        needs_key(port, site, "create-transaction", "not valid", {**FIRE_PREFS, "firefly_url": "money.example"})
        refused_key(port, "create-transaction", {**FIRE_PREFS, "firefly_pat": "wrong"})
        fails_and_recovers(port, site, "create-transaction", "Наличные", preferences=FIRE_PREFS)
        site.down = (302, "")
        assert "redirect" in shown(port.open("create-transaction", preferences=FIRE_PREFS)[1])
        site.down = None

        session, view = port.open("create-transaction", preferences=FIRE_PREFS)
        form = fields(view)
        assert (form["source_id"]["defaultValue"], form["destination_id"]["defaultValue"], form["date"]["defaultValue"]) == ("1", "2", date.today().isoformat())
        good = {"type": "withdrawal", "source_id": "1", "destination_id": "2", "description": "Обед 🍲", "date": "2026-12-23", "amount": "0,50"}
        for key, bad in [("amount", "0"), ("amount", "много"), ("description", " "), ("date", "вчера"), ("destination_id", "1")]:
            view = press(port, session, view, "Create", **{**good, key: bad})
            toast(view, "failure")
        assert site.sent == [], "Wrong values are not sent"
        view = press(port, session, view, "Create", **{**good, "description": "refuse"})
        assert "Wrong source." in toast(view, "failure")
        site.down = 502
        view = press(port, session, view, "Create", **good)
        assert "Look there before" in toast(view, "failure")
        assert len(site.sent) == 2, "A failed change is not repeated"
        site.down = None
        view = press(port, session, view, "Create", **good)
        assert "Обед" in markdown(view) and len(site.sent) == 3
        assert site.sent[-1] == (FIRE + "transactions", {"transactions": [{**good, "amount": "0.50"}]})
        press(port, session, view, "Open in Firefly III")
        assert opened(port) == "http://money.example/firefly/transactions/show/77"
        assert "amount" in fields(press(port, session, view, "Create Another"))


def test_firefly_search_accounts(data):
    site = firefly()
    with drive(data, "firefly-iii", site) as port:
        fails_and_recovers(port, site, "search-accounts", "Наличные", preferences=FIRE_PREFS)
        session, view = port.open("search-accounts", preferences=FIRE_PREFS)
        assert titles(view) == ["Наличные 💶", "Shop"] and notes(view, "Наличные 💶") == ["KZ75", "€1,234.50"] and notes(view, "Shop") == ["Inactive", "-€10.00"]
        assert node(view, "Наличные 💶")["props"]["subtitle"] == "Savings account"
        assert titles(port.search(session, "НАЛ")) == ["Наличные 💶"]
        view = port.search(session, "")
        press(port, session, view, "Copy IBAN", "Наличные 💶")
        assert copied(port) == "KZ75"

        view = press(port, session, view, "Show Transactions", "Наличные 💶")
        assert titles(view) == ["Lunch 1", "Lunch 2"] and notes(view, "Lunch 1") == ["Food", "Dec 23, 2026", "-€12.50"]
        view = more(port, session)
        assert len(items(view)) == 4 and not props(view)["pagination"]["hasMore"]
        form = press(port, session, view, "Create Transaction", "Lunch 1")
        count = len(site.asked)
        view = press(port, session, form, "Create", type="withdrawal", source_id="1", destination_id="2", description="Tea", date="2026-12-24", amount="3")
        assert toast(view) == "Transaction created" and titles(view) == ["Lunch 1", "Lunch 2"] and len(site.asked) == count + 2
        view = back(port, session, view)

        # A liability needs more fields; they appear with the type.
        view = press(port, session, view, "Create Account", "Shop")
        assert "account_role" in fields(view) and "interest" not in fields(view)
        view = port.act(session, fields(view)["type"]["actionId"], value="liabilities")
        assert "interest" in fields(view) and "account_role" not in fields(view)
        view = press(port, session, view, "Create", name=" ")
        toast(view, "failure")
        view = press(port, session, view, "Create", name="Ипотека", interest="3,5", liability_type="mortgage", liability_direction="debit", interest_period="yearly", notes="")
        assert toast(view) == "Created Ипотека" and titles(view) == ["Наличные 💶", "Shop"]
        assert site.sent[-1] == (FIRE + "accounts", {"name": "Ипотека", "type": "liabilities", "liability_type": "mortgage", "liability_direction": "debit",
                                                     "interest_period": "yearly", "interest": "3.5"}), site.sent[-1]


# --- Gumroad --------------------------------------------------------------------------------

GUM = "api.gumroad.com/v2/"


def gumroad():
    def sale(n, price):
        return {"id": f"sale{n}", "product_name": f"Книга {n}", "price": price, "formatted_total_price": f"${price / 100:.2f}", "created_at": "2026-12-23T10:00:00Z",
                "email": f"buyer{n}@example.com", "order_id": 1000 + n, "quantity": 1, "referrer": "direct", "variants_and_quantity": "(Large)", "refunded": n == 3}

    def sales(query, _):
        if query.get("product_id"):
            return {"success": True, "sales": [sale(9, 900)]}
        if query.get("page_key") == "k2":
            return {"success": True, "sales": [sale(1, 0), sale(3, 300)]}
        return {"success": True, "sales": [sale(1, 0), sale(2, 200)], "next_page_url": "/v2/sales?page_key=k2"}

    product = {"id": "p1=", "name": "Книга *1*", "formatted_price": "$5", "sales_count": "1200", "short_url": "https://me.gumroad.com/l/a", "thumbnail_url": None,
               "description": "<p>Tom &amp; <b>Jerry</b></p><script>x()</script>", "tags": ["art"], "published": True, "variants": [{"title": "Size", "options": [{"name": "Large"}]}]}
    return Site({GUM + "sales": sales, GUM + "products": {"success": True, "products": [product]}}, lambda query, _: query.get("access_token") == SECRET, (401, ""))


def test_gumroad_view_sales(data):
    site, prefs = gumroad(), {"token": SECRET}
    with drive(data, "gumroad", site) as port:
        needs_key(port, site, "view-sales", "Add a Gumroad access token")
        refused_key(port, "view-sales", {"token": "wrong"})
        fails_and_recovers(port, site, "view-sales", "Книга 2", preferences=prefs)
        site.table[GUM + "products"], good = (500, "down"), site.table[GUM + "products"]
        assert titles(port.open("view-sales", preferences=prefs)[1]) == ["Книга 1", "Книга 2"], "Sales do not depend on products"
        site.table[GUM + "products"] = good

        session, view = port.open("view-sales", preferences=prefs)
        press(port, session, view, "Copy Customer Email", "Книга 2")
        assert copied(port) == "buyer2@example.com"
        count = len(site.asked)
        view = press(port, session, view, "Hide $0 Sales", "Книга 1")
        assert titles(view) == ["Книга 2"] and chosen(view) == "hide_zero" and len(site.asked) == count
        view = more(port, session)
        assert titles(view) == ["Книга 2", "Книга 3"] and notes(view, "Книга 3") == ["Refunded", "$3.00"]
        view = press(port, session, view, "Show All Sales", "Книга 2")
        assert titles(view) == ["Книга 1", "Книга 2", "Книга 3"] and not props(view)["pagination"]["hasMore"]
        view = choose(port, session, view, "p1=")
        assert titles(view) == ["Книга 9"] and ("product_id", "p1=") in site.asked[-1][1].items()
        view = press(port, session, view, "Show Details", "Книга 9")
        facts = labels(view["root"])
        assert facts["Order Number"] == "1009" and facts["Variant"] == "Large" and facts["Price"] == ["$9.00"], facts
        assert titles(back(port, session, view)) == ["Книга 9"]


def test_gumroad_view_products(data):
    site, prefs = gumroad(), {"token": SECRET}
    with drive(data, "gumroad", site) as port:
        needs_key(port, site, "view-products", "Add a Gumroad access token")
        fails_and_recovers(port, site, "view-products", "Книга", preferences=prefs)
        site.down = (200, {"success": False, "message": f"Bad {SECRET}"})
        assert "Gumroad says: Bad ***" in shown(port.open("view-products", preferences=prefs)[1])
        site.down = None
        session, view = port.open("view-products", preferences=prefs)
        assert notes(view, "Книга *1*") == ["1,200 sales"]
        press(port, session, view, "Open in Browser", "Книга *1*")
        assert opened(port) == "https://me.gumroad.com/l/a"
        assert "No products" in shown(port.search(session, "zzz")) and titles(port.search(session, "ART")) == ["Книга *1*"]
        view = press(port, session, port.search(session, ""), "Show Details", "Книга *1*")
        text, facts = markdown(view), labels(view["root"])
        assert "Tom & Jerry" in text and "x()" not in text and "Книга *1*" in text, text
        assert facts["Options"] == "Size: Large" and facts["Status"] == "Published" and facts["Tags"] == ["art"], facts
        press(port, session, view, "Copy Product URL")
        assert copied(port) == "https://me.gumroad.com/l/a"


if __name__ == "__main__":
    run(globals())
