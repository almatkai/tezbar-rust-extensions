"""Protocol tests for the markets lane. Run through tools/verify.py.

Every request goes to a local server and every effect is synthetic, so nothing here can reach a
real account, move money or change a real expense.
"""
import base64
from contextlib import contextmanager
from datetime import date, datetime, timedelta, timezone
import hashlib
import hmac
import json
from pathlib import Path
import sys
import time
from urllib.parse import parse_qsl, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
SECRET = "secret-key-0451"
LONG = "длинно🚀" * 3000


# --- helpers --------------------------------------------------------------------------------

class Site:
    """Canned answers by "host/path": JSON data, a finished (status, body[, headers]), or a function
    of the query and the sent JSON. `down` answers everything instead; `allowed` checks the login."""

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
        if n["type"].endswith(("Metadata.Label", "Metadata.Link")):
            out[n["props"]["title"]] = n["props"]["text"]
        if n["type"].endswith("Metadata.TagList"):
            out[n["props"]["title"]] = [t["props"]["text"] for t in n["children"]]
    return out


def sections(view):
    return [n["props"]["title"] for n in nodes(view["root"]) if n["type"] == "List.Section"]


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


def offers(view, title, item):
    ids = node(view, item)["props"]["actionIds"]
    return any(a["title"] == title and a["id"] in ids for a in view["actions"])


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


def asked_first(port):
    """The questions put to the user so far."""
    return [params for method, params in port.calls if method == "host.dialog.confirm"]


def fails_and_recovers(port, site, command, good, *, preferences=None, arguments=None, search=None):
    """Server trouble, a refused request and nonsense are shown; "Refresh" recovers."""
    if search is None:
        site.down = 503
    session, view = port.open(command, preferences=preferences, arguments=arguments)
    if search is not None:
        site.down = 503
        view = port.search(session, search)
    assert "503" in shown(view), shown(view)
    for trouble in [429, 404, (200, "<html>"), (200, "[]"), (200, "null"), (200, "7")]:
        site.down = trouble
        view = press(port, session, view, "Refresh")
        assert good not in shown(view), shown(view)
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


# --- menu bar -------------------------------------------------------------------------------

TRAY = {"host.tray.set": True, "host.tray.remove": True, "host.background.release": {"retained": False},
        "host.background.retain": {"retained": True}}


def menus(port):
    return [params for method, params in port.calls if method == "host.tray.set"]


def entries(menu):
    return [i["title"] for i in menu["items"] if i.get("kind") != "separator"]


def click(port, title, error=None):
    menu = menus(port)[-1]
    entry = next(i for i in menu["items"] if title in i["title"])
    port.request("background.event", resourceId=menu["resourceId"], actionId=entry["id"], error=error)


def pump_until(port, ready):
    """Serves host calls of background work until `ready` holds for the newest menu."""
    end = time.monotonic() + 40
    while not (menus(port) and ready(menus(port)[-1])):
        assert time.monotonic() < end, f"The menu stays {menus(port)[-1:]}"
        frame = port._frame(20)
        if frame["type"] == "request":
            port._serve(frame)


# --- Banca d'Italia -------------------------------------------------------------------------

BANCA = "tassidicambio.bancaditalia.it/terzevalute-wf-web/rest/v1.0/dailyRates"


def test_banca_index(data):
    today = date.today()

    def rates(query, _):
        day = date.fromisoformat(query["referenceDate"])
        if day == today or day.year == 2000:
            return {"rates": []}
        rows = [("USD", "1.25"), ("GBP", "0.5"), ("XOF", "655.957"), ("XOF", "655.957"), ("BAD", "N.A.")]
        return {"rates": [{"isoCode": c, "currency": f"Name {c}", "avgRate": r, "exchangeConventionCode": "C"} for c, r in rows]}

    site = Site({BANCA: rates})
    with drive(data, "banca-d-italia-currency-converter", site) as port:
        fails_and_recovers(port, site, "index", "1.00 EUR = 1.250000 USD")
        session, view = port.open("index", preferences={"decimals": "2"})
        form = fields(view)
        assert options(view["root"], "Form.Dropdown.Item")[:4] == ["EUR", "GBP", "USD", "XOF"]
        assert (form["from0"]["defaultValue"], form["to0"]["defaultValue"]) == ("EUR", "USD")
        assert "these are from" in shown(view), "Today has no rates, so yesterday's are used and named"

        good = {"referenceDate": "2024-03-15", "from0": "USD", "to0": "GBP", "fromAmount": "1 000,5"}
        view = press(port, session, view, "Convert", **good)
        assert toast(view) == "1,000.50 USD = 400.20 GBP" and "Rates of Mar 15, 2024" in shown(view), view["effects"]
        press(port, session, view, "Copy Result")
        assert copied(port) == "400.20"
        for bad in ["", "0", "-1", "много 💰", LONG]:
            view = press(port, session, view, "Convert", **{**good, "fromAmount": bad})
            assert "amount" in toast(view, "failure")
        for bad in ["2999-01-01", "15.03.2024"]:
            view = press(port, session, view, "Convert", **{**good, "referenceDate": bad})
            assert "date" in toast(view, "failure")
        view = press(port, session, view, "Convert", **{**good, "referenceDate": "2000-01-09"})
        assert "no rates" in toast(view, "failure")
        view = press(port, session, view, "Switch Currencies", **good)
        assert toast(view) == "1,000.50 GBP = 2,501.25 USD"
        assert (fields(view)["from1"]["defaultValue"], fields(view)["to1"]["defaultValue"]) == ("GBP", "USD")
        _, view = port.open("index")
        assert fields(view)["from0"]["defaultValue"] == "GBP", "The pair is remembered"


# --- Blockchain Gas Tracker -----------------------------------------------------------------

def test_gas_current(data):
    def explorer(query, _):
        if query["chainid"] == "56":
            return {"status": "0", "message": "NOTOK", "result": f"Free API access is not supported, key {query['apikey']}"}
        if query["action"] == "ethprice":
            return {"status": "1", "result": {"ethusd": "2000", "ethusd_timestamp": "1"}}
        return {"status": "1", "result": {"LastBlock": "77", "SafeGasPrice": "10", "ProposeGasPrice": "20", "FastGasPrice": "30"}}

    fees = {"result": {"oldestBlock": "0x10", "baseFeePerGas": ["0x1", "0x3b9aca00"], "reward": [["0x0", "0x3b9aca00", "0x77359400"]]}}
    site = Site({"api.etherscan.io/v2/api": explorer, "POST bsc-rpc.publicnode.com/": fees,
                 "api.coingecko.com/api/v3/simple/price": lambda q, _: {q["ids"]: {"usd": 1000}}})
    with drive(data, "blockchain-gas-tracker", site) as port:
        fails_and_recovers(port, site, "currentGas", "10.00 gwei")
        session, view = port.open("currentGas")
        assert titles(view)[:5] == ["Slow", "Average", "Fast", "ETH Price", "Last Block"]
        assert notes(view, "Slow") == ["0.00021 ETH", "$0.21"] and notes(view, "Last Block") == ["77"]
        assert all("apikey" not in q for _, q in site.asked)
        view = port.search(session, "100,000")
        assert notes(view, "Fast") == ["0.003 ETH", "$3.00"]
        for bad in ["много", "0", LONG]:
            view = port.search(session, bad)
            assert "is not a gas limit" in shown(view) and notes(view, "Slow") == []
        press(port, session, view, "Copy Gas Price", "Average")
        assert copied(port) == "20"
        press(port, session, view, "Open Gas Tracker", "Go to Gas Tracker")
        assert opened(port) == "https://etherscan.io/gastracker"

        # With a key the explorer gives the price; BNB falls back to a public node and says so.
        session, view = port.open("currentGas", preferences={"ethscanKey": SECRET})
        assert notes(view, "Slow") == ["0.00021 ETH", "$0.42"]
        view = choose(port, session, view, "bnb")
        assert node(view, "Average")["props"]["subtitle"] == "2.00 gwei" and "not supported" in shown(view), shown(view)
        _, view = port.open("currentGas")
        assert chosen(view) == "bnb" and "paid keys" in shown(view)


# --- Coinbase Pro ---------------------------------------------------------------------------

def test_coinbase_index(data):
    secret = base64.b64encode(b"signing").decode()
    prefs = {"coinbasePassphrase": SECRET, "coinbaseSecret": secret, "coinbaseApiKey": "view-key"}

    def signed(query, headers):
        if "cb-access-sign" not in headers:
            return True
        text = f"{headers['cb-access-timestamp']}GET/accounts".encode()
        right = base64.b64encode(hmac.new(b"signing", text, hashlib.sha256).digest()).decode()
        fresh = abs(int(headers["cb-access-timestamp"]) - time.time()) < 30
        return fresh and (headers["cb-access-sign"], headers["cb-access-key"], headers["cb-access-passphrase"]) == (right, "view-key", SECRET)

    accounts = [{"currency": "USD", "available": "12"}, {"currency": "BTC", "available": "0.5"}, {"currency": "ETH", "available": "0.0"},
                {"currency": "ODD", "available": "3"}, {"currency": "SOL", "available": "2"}]
    price = lambda amount: {"data": {"amount": amount}}
    site = Site({"api.exchange.coinbase.com/accounts": accounts, "api.coinbase.com/v2/prices/BTC-USD/sell": price("60000.5"),
                 "api.exchange.coinbase.com/products/SOL-USD/ticker": {"price": "100"}, "api.coinbase.com/v2/prices/BTC-EUR/sell": price("50000")},
                signed, (401, {"message": f"Invalid Passphrase {SECRET}"}))
    with drive(data, "coinbase-pro", site) as port:
        needs_key(port, site, "index", "Add the API key")
        needs_key(port, site, "index", "secret is not complete", {**prefs, "coinbaseSecret": "%%%"})
        session, view = port.open("index", preferences={**prefs, "coinbaseApiKey": "old"})
        assert "Invalid Passphrase ***" in shown(view), shown(view)
        fails_and_recovers(port, site, "index", "$30,212.25", preferences=prefs)
        session, view = port.open("index", preferences=prefs)
        assert titles(view) == ["$30,212.25", "0.50 BTC", "2.00 SOL", "12.00 USD", "3.00 ODD"]
        assert "Without ODD" in node(view, "$30,212.25")["props"]["subtitle"] and notes(view, "0.50 BTC") == ["1 BTC = $60,000.50"]
        press(port, session, view, "Copy Balance", "0.50 BTC")
        assert copied(port) == "0.5"
        press(port, session, view, "Open in Coinbase Exchange", "0.50 BTC")
        assert opened(port) == "https://exchange.coinbase.com/trade/BTC-USD"
        view = press(port, session, view, "View in EUR", "$30,212.25")
        assert titles(view)[0] == "\u20ac25,000.00", titles(view)
        site.table["api.exchange.coinbase.com/accounts"] = []
        assert "No Balances" in shown(press(port, session, view, "Refresh"))
        assert site.sent == [], "Nothing is ever ordered"


# --- CoinGecko ------------------------------------------------------------------------------

GECKO = "api.coingecko.com/api/v3/"


def gecko():
    coins = [("fake", "btc", "BTC"), ("bitcoin", "btc", "Bitcoin"), ("ethereum", "eth", "Ethereum"), ("мем", "мем", "Мемкоин 🚀")]
    coins += [(f"filler-{n}", f"f{n}", f"Filler {n}") for n in range(150)]
    now = datetime(2026, 12, 23, tzinfo=timezone.utc)
    prices = [[int((now - timedelta(days=30 - n)).timestamp() * 1000), 100.0 + n] for n in range(31)]
    return Site({
        GECKO + "coins/list": [{"id": i, "symbol": s, "name": n} for i, s, n in coins],
        GECKO + "coins/markets": [{"id": "bitcoin"}, {"id": "ethereum"}],
        GECKO + "simple/price": lambda q, _: {q["ids"]: {q["vs_currencies"]: 50000.5}} if q["ids"] == "bitcoin" else {q["ids"]: {}},
        GECKO + "coins/bitcoin/market_chart": {"prices": prices},
        GECKO + "coins/bitcoin": {"name": "Bitcoin", "symbol": "btc", "market_cap_rank": 1, "genesis_date": "2009-01-03",
                                  "links": {"homepage": ["", "javascript:x", "https://bitcoin.org/"]}, "categories": ["Layer 1", None]},
    })


def test_coingecko_index(data):
    site = gecko()
    with drive(data, "coingecko", site) as port:
        fails_and_recovers(port, site, "index", "Bitcoin")
        site.asked.clear()
        session, view = port.open("index", preferences={"currency": "eur"})
        assert titles(view) == ["Bitcoin", "Ethereum"] and site.asked == [], "The list of coins is kept"
        view = port.search(session, "btc")
        assert titles(view) == ["Bitcoin", "BTC"] and notes(view, "Bitcoin") == ["#1"]
        assert len(titles(port.search(session, "filler"))) == 100
        assert "No coin matches" in shown(port.search(session, LONG))
        view = port.search(session, "МЕМ")
        assert titles(view) == ["Мемкоин 🚀"]
        view = press(port, session, view, "Get Price", "Мемкоин 🚀")
        assert "no price in EUR" in toast(view, "failure")
        view = press(port, session, view, "Add to Favorites", "Мемкоин 🚀")
        assert sections(view)[0] == "Favorites"

        view = port.search(session, "")
        assert sections(view) == ["Favorites", "Largest Coins"] and titles(view)[0] == "Мемкоин 🚀"
        view = press(port, session, view, "Get Price", "Bitcoin")
        assert toast(view) == "Bitcoin: \u20ac50,000.50"
        press(port, session, view, "Open in Browser", "Bitcoin")
        assert opened(port) == "https://www.coingecko.com/en/coins/bitcoin"
        inner = press(port, session, view, "Get Historical Price", "Bitcoin")
        assert "| December 23, 2026 | \u20ac130.00 |" in markdown(inner) and "data:image/svg+xml" in markdown(inner)
        assert labels(inner["root"]) == {"Now": "\u20ac130.00", "Change": "+30.00%", "Lowest": "\u20ac100.00", "Highest": "\u20ac130.00"}
        view = back(port, session, inner)
        inner = press(port, session, view, "Get Info", "Bitcoin")
        assert labels(inner["root"])["Homepage"] == "https://bitcoin.org/" and labels(inner["root"])["Market Cap Rank"] == "#1"
        view = back(port, session, inner)
        inner = press(port, session, view, "Get Info", "Ethereum")
        assert "could not find" in shown(inner)
        view = press(port, session, back(port, session, inner), "Remove from Favorites", "Мемкоин 🚀")
        assert sections(view) == ["Largest Coins"]


def test_coingecko_calculate(data):
    site = gecko()
    with drive(data, "coingecko", site) as port:
        fails_and_recovers(port, site, "calculate", "Bitcoin (BTC)")
        session, view = port.open("calculate", preferences={"currency": "eur"})
        form = fields(view)
        assert (form["coin0"]["defaultValue"], form["currency0"]["defaultValue"], form["coin0"]["title"]) == ("bitcoin", "eur", "From")
        view = press(port, session, view, "Calculate", amount0="0,5", coin0="bitcoin", currency0="usd")
        assert toast(view) == "0.50 BTC = $25,000.25"
        press(port, session, view, "Copy Result")
        assert copied(port) == "$25,000.25"
        press(port, session, view, "Copy Result Without Formatting")
        assert copied(port) == "25000.25"
        for bad in ["", "0", "-1", "много", LONG]:
            view = press(port, session, view, "Calculate", amount0=bad, coin0="bitcoin", currency0="usd")
            assert "amount" in toast(view, "failure")
        view = press(port, session, view, "Swap Field Order", amount0="100001", coin0="bitcoin", currency0="usd")
        form = fields(view)
        assert (form["currency1"]["title"], form["coin1"]["title"], form["currency1"]["defaultValue"]) == ("From", "To", "usd")
        view = press(port, session, view, "Calculate", amount1="100001", coin1="bitcoin", currency1="usd")
        assert toast(view) == "100,001.00 USD = 2.00 BTC"

        # Any other coin comes from a search; what was typed stays.
        view = press(port, session, view, "Choose Another Coin", amount1="7", coin1="bitcoin", currency1="usd")
        view = port.search(session, "мем")
        view = press(port, session, view, "Use This Coin", "Мемкоин 🚀")
        form = fields(view)
        assert (form["coin2"]["defaultValue"], form["amount2"]["defaultValue"]) == ("мем", "7"), form
        view = press(port, session, view, "Calculate", amount2="7", coin2="мем", currency2="usd")
        assert "no price in USD" in toast(view, "failure")


# --- Coinpaprika ----------------------------------------------------------------------------

def test_coinpaprika(data):
    quote = {"price": 2.5, "market_cap": 1e9, "percent_change_24h": 1.5, "percent_change_7d": -2, "ath_price": 5, "ath_date": "2024-12-17T14:59:00Z"}
    coins = [{"id": f"c{n}", "name": f"Coin {n}", "symbol": f"s{n}", "rank": n, "quotes": {"USD": quote, "BTC": {"price": 0.00001}}} for n in range(1500, 0, -1)]
    site = Site({"api.coinpaprika.com/v1/tickers": coins})
    with drive(data, "coinpaprika", site) as port:
        fails_and_recovers(port, site, "coinpaprika", "Coin 1")
        session, view = port.open("coinpaprika")
        assert titles(view)[:2] == ["Coin 1", "Coin 2"] and len(titles(view)) == 100
        assert len(titles(more(port, session))) == 200
        facts = labels(node(view, "Coin 1"))
        assert (facts["Price"], facts["Price in Bitcoin"], facts["Market Cap"]) == ("$2.50", "0.00001 BTC", "$1.0B | 0 BTC"), facts
        assert (facts["1 Day"], facts["1 Year"], facts["All-Time High"]) == ("+1.50% | -", "- | -", "$5.00, Dec 17, 2024")
        view = port.search(session, "s1499")
        view = press(port, session, view, "Add To Favorites", "Coin 1499")
        assert sections(view) == ["Favorites"] and "added" in toast(view)
        view = port.search(session, "")
        assert sections(view) == ["Favorites", "Coin List"] and titles(view).count("Coin 1499") == 1
        view = press(port, session, view, "Show Favorites in Coin List", "Coin 1")
        view = port.search(session, "1499")
        assert titles(view) == ["Coin 1499", "Coin 1499"], "Now it is in both lists"
        press(port, session, view, "Copy Price", "Coin 1499")
        assert copied(port) == "$2.50"
        press(port, session, view, "Open in Browser", "Coin 1499")
        assert opened(port) == "https://coinpaprika.com/coin/c1499/"
        assert "No Coins" in shown(port.search(session, LONG))
        _, view = port.open("coinpaprika")
        assert titles(view)[0] == "Coin 1499", "Favorites are remembered"


# --- DEX Screener ---------------------------------------------------------------------------

def test_dex_index(data):
    pair = {"chainId": "solana", "dexId": "raydium", "url": "https://dexscreener.com/solana/x", "baseToken": {"name": "Пепе 🐸", "symbol": "PEPE", "address": "Addr1"},
            "quoteToken": {"symbol": "SOL"}, "priceUsd": "0.000003912", "priceChange": {"h24": -5.5}, "liquidity": {"usd": 1234567}, "volume": {"h24": 10}}
    bare = {"chainId": "base", "dexId": "uni", "url": "javascript:x", "baseToken": {"name": "B", "symbol": "B"}, "quoteToken": {"symbol": "Q"}}
    site = Site({"api.dexscreener.com/latest/dex/search": lambda q, _: {"pairs": [pair, bare] if q["q"] == "пепе & co" else None}})
    with drive(data, "dex-screener", site) as port:
        session, view = port.open("index")
        assert "Search for a Token" in shown(view) and site.asked == []
        fails_and_recovers(port, site, "index", "$PEPE/$SOL", search="пепе & co")
        assert "No pair matches" in shown(port.search(session, LONG))
        view = port.search(session, "пепе & co")
        name = "Пепе 🐸 | $PEPE/$SOL"
        assert notes(view, name) == ["Liquidity $1.2M", "24h $10", "-5.50%", "$0.000003912"], notes(view, name)
        assert notes(view, "B | $B/$Q") == ["No price"] and not offers(view, "Copy Price", "B | $B/$Q")
        press(port, session, view, "Copy Token Address", name)
        assert copied(port) == "Addr1"
        press(port, session, view, "Copy Price", name)
        assert copied(port) == "0.000003912"
        press(port, session, view, "Open in Browser", name)
        assert opened(port) == "https://dexscreener.com/solana/x"
        port.act(session, action(view, "Open in Browser", node(view, "B | $B/$Q")["props"]), error="cannot be opened")


# --- iCloud prices --------------------------------------------------------------------------

def test_icloud_index(data):
    def region(country, code, yuan):
        plans = [{"Name": "50GB", "Price": yuan * 2, "PriceInCNY": yuan}, {"Name": "2TB", "Price": 30 - yuan, "PriceInCNY": 30 - yuan}]
        return {"Country": country, "CountryISO": code, "Currency": f"{code}D", "UpdatedAt": "2026-12-23T00:00:00Z", "Plans": plans}

    site = Site({"api.owo.nz/prices": [region("Turkey", "TR", 9.5), region("Egypt", "EG", 4), region("India", "IN", 4)]})
    with drive(data, "icloud-global-pricing-comparison", site) as port:
        fails_and_recovers(port, site, "index", "Egypt")
        session, view = port.open("index")
        assert titles(view) == ["Egypt", "India", "Turkey"] and chosen(view) == "50GB"
        assert notes(view, "India") == ["8 IND", "4.00 CNY", "#1"] and notes(view, "Turkey")[2] == "#2"
        assert "Dec 23, 2026" in sections(view)[0]
        view = choose(port, session, view, "2TB")
        assert titles(view)[0] == "Turkey"
        view = choose(port, session, view, "6TB")
        assert "No region has a price" in shown(view)
        view = choose(port, session, view, "2TB")
        press(port, session, view, "Copy Price", "Turkey")
        assert copied(port) == "Turkey: 20.5 TRD (20.50 CNY)"
        press(port, session, view, "Open in Browser", "Turkey")
        assert opened(port) == "https://icloud.owo.nz/"


# --- Polymarket -----------------------------------------------------------------------------

GAMMA, POLY = "gamma-api.polymarket.com/", "data-api.polymarket.com/v2/"
WALLET = "0x84cfffc3f16dcc353094de30d4a45226eccd2f63"


def poly():
    def market(n, price, **extra):
        return {"conditionId": f"0xc{n}", "question": f"Will {n} win?", "groupItemTitle": f"Кандидат {n}", "slug": f"m-{n}", "outcomes": '["Yes", "No"]',
                "outcomePrices": json.dumps([str(price), str(1 - price)]), "clobTokenIds": f'["{n}1", "{n}2"]', "volume24hr": 1500000.4, "active": True,
                "spread": 0.01, "orderMinSize": 5, "orderPriceMinTickSize": 0.001, **extra}

    event = {"slug": "who-wins", "title": "Who wins? 🗳", "volume24hr": 2.5e6, "tags": [{"label": "Politics"}],
             "markets": [market(1, 0.25), market(2, 0.75), {"question": "broken"}, *[market(n, 0.001) for n in range(3, 160)]]}

    def positions(query, _):
        def position(n, **extra):
            return {"title": f"Bet {n}", "event_slug": "who-wins", "slug": "m-2", "condition_id": "0xc2", "outcome": "Yes", "avg_price": 0.5, "current_price": 0.6,
                    "current_value": 1234.5, "unrealized_pnl": 20, "realized_pnl": -30, "end_date": "2999-01-01", "last_event_at": 1784150333, **extra}
        if query["status"] == "OPEN":
            rows = [position(1), position(2, redeemable=True), position(3, current_price=1), position(4, end_date="2020-01-01")]
            return {"data": rows, "pagination": {"has_more": False, "next_cursor": None}}
        if query.get("title"):
            return {"data": [], "pagination": {}}
        page = 1 if query.get("cursor") == "next" else 0
        return {"data": [position(f"old {page}-{n}") for n in range(10)], "pagination": {"has_more": page == 0, "next_cursor": "next" if page == 0 else None}}

    def leaderboard(query, _):
        if "user" not in query:
            return {"data": [{"rank": 1, "user_id": WALLET, "user_name": "moose", "x_username": "moose_x"}, {"user_id": "bad"}]}
        if query["category"] == "weather":
            return {"data": None}
        return {"data": {"pnl": -1234.5 if query["time_period"] == "all" else 10, "rank_pnl": 3345300 if query["category"] == "overall" else 0, "x_username": "moose_x"}}

    return Site({
        GAMMA + "events": lambda q, _: [event] if q.get("slug", "who-wins") == "who-wins" else [],
        GAMMA + "public-search": lambda q, _: ({"profiles": [{"name": "", "pseudonym": "Лось", "proxyWallet": WALLET}]} if "search_profiles" in q
                                               else {"events": [event]} if q["q"] == "wins" else {}),
        GAMMA + "public-profile": lambda q, _: {"proxyWallet": WALLET, "name": "moose"} if q["address"] == WALLET else (404, {}),
        POLY + "leaderboard": leaderboard, POLY + "positions": positions,
        POLY + "prices-history": lambda q, _: {"data": [{"timestamp": t, "price": 0.1 * t} for t in range(1, 5)]} if q["token_id"] == "21" else (500, ""),
    })


def test_polymarket_markets(data):
    site = poly()
    with drive(data, "polymarket", site) as port:
        fails_and_recovers(port, site, "search-for-market", "Who wins?")
        session, view = port.open("search-for-market")
        assert notes(view, "Who wins? 🗳") == ["24h $2.5M"] and sections(view) == ["Most Traded Today"]
        assert "No open event matches" in shown(port.search(session, LONG))
        view = port.search(session, "wins")
        press(port, session, view, "Copy Market Summary", "Who wins? 🗳")
        assert copied(port) == "Who wins? 🗳\nVolume in 24h $2.5M\nMarkets: 160"
        event = press(port, session, view, "View Markets", "Who wins? 🗳")
        assert titles(event)[:2] == ["Кандидат 2", "Кандидат 1"] and len(titles(event)) == 100
        assert len(titles(more(port, session))) == 159, "A market without prices is left out"
        event = port.search(session, "кандидат 2")
        assert notes(event, "Кандидат 2") == ["75.0%", "24h $1.5M"]
        press(port, session, event, "Open Market", "Кандидат 2")
        assert opened(port) == "https://polymarket.com/event/who-wins/"
        detail = press(port, session, event, "View Market Details", "Кандидат 2")
        facts = labels(detail["root"])
        assert "data:image/svg+xml" in markdown(detail) and "🔵 Yes" in markdown(detail) and "🟢" not in markdown(detail)
        assert (facts["Outcomes"], facts["Status"], facts["Tags"]) == (["Yes $0.75", "No $0.25"], ["Active"], ["Politics"]), facts
        assert (facts["Volume in 24 Hours"], facts["Spread"]) == ("$1,500,000.00", "$0.01")
        event = back(port, session, detail)
        raw = press(port, session, event, "View Raw Data", "Кандидат 2")
        assert '"conditionId": "0xc2"' in props(raw)["markdown"]
        press(port, session, raw, "Copy Raw Data")
        assert json.loads(copied(port))["slug"] == "m-2"
        event = back(port, session, raw)
        # A failed chart is explained and does not hide the facts.
        view = press(port, session, port.search(session, "кандидат 1"), "View Market Details", "Кандидат 1")
        assert "price history could not be loaded" in markdown(view) and "Question" in labels(view["root"])


def test_polymarket_traders(data):
    site = poly()
    with drive(data, "polymarket", site) as port:
        fails_and_recovers(port, site, "search-for-trader", "moose")
        session, view = port.open("search-for-trader")
        assert titles(view) == ["moose"] and notes(view, "moose") == ["@moose_x", "-$1,234.50", "#3,345,300"]
        count = len(site.asked)
        assert "Keep Typing" in shown(port.search(session, "мо")) and len(site.asked) == count
        assert titles(port.search(session, "лось")) == ["Лось"]
        assert "No Traders" in shown(port.search(session, "0x" + "0" * 40))
        view = port.search(session, WALLET)
        press(port, session, view, "Copy Wallet Address", "moose")
        assert copied(port) == WALLET
        press(port, session, view, "Open X Profile", "moose")
        assert opened(port) == "https://x.com/moose_x"

        view = press(port, session, view, "View Details", "moose")
        assert sections(view) == ["Profit", "All-Time Rank by Profit", "Active Positions (1)", "Trade History (10)"], sections(view)
        assert notes(view, "All-Time Profit") == ["-$1,234.50"] and notes(view, "Daily Profit") == ["+$10.00"]
        assert node(view, "Bet 1")["props"]["subtitle"] == "Worth $1,234.50, entry $0.50" and notes(view, "Bet 1") == ["Yes", "+$20.00"]
        view = press(port, session, view, "Load More", "Load More")
        assert "Trade History (20)" in sections(view) and "Load More" not in titles(view)
        assert notes(view, "Bet old 1-9") == ["Yes", "-$30.00"]
        press(port, session, view, "Copy Market URL", "Bet 1")
        assert copied(port) == "https://polymarket.com/event/who-wins/"
        press(port, session, view, "Open Polymarket Profile", "Bet 1")
        assert opened(port) == f"https://polymarket.com/profile/{WALLET}"
        detail = press(port, session, view, "View Full Market Details", "Bet 1")
        assert labels(detail["root"])["Question"] == "Will 2 win?"
        back(port, session, detail)
        site.asked.clear()
        view = port.search(session, "bet")
        assert sections(view) == ["Active Positions (1)"] and all(path == POLY + "positions" for path, _ in site.asked)
        assert all(query["title"] == "bet" for _, query in site.asked)


# --- Splitwise ------------------------------------------------------------------------------

SPLIT, SPLIT_PREFS = "secure.splitwise.com/api/v3.0/", {"personalAccessToken": SECRET}


def splitwise(result):
    def person(i, first, last=None, **extra):
        return {"id": i, "first_name": first, "last_name": last, "picture": {}, **extra}

    def share(who, paid, owed):
        return {"user": who, "user_id": who["id"], "paid_share": paid, "owed_share": owed, "net_balance": str(float(paid) - float(owed))}

    me, anna, bob = person(1, "Я", default_currency="KZT"), person(2, "Анна", "Петрова"), person(3, "Bob")
    expense = {"id": 50, "description": "Ужин 🍕", "cost": "10.0", "currency_code": "EUR", "date": "2026-12-20T18:30:00Z", "group_id": 7, "category": {"name": "Dining"},
               "users": [share(me, "10.0", "5.0"), share(anna, "0.0", "5.0")], "receipt": {"original": "https://example.com/r(1).jpg"}, "updated_at": "2026-12-21T10:00:00Z",
               "updated_by": anna}
    odd = {**expense, "id": 51, "description": "Uneven", "users": [share(me, "10.0", "2.0"), share(anna, "0.0", "8.0")], "receipt": {"original": None}, "group_id": None}
    friends = [person(2, "Анна", "Петрова", balance=[{"amount": "12.5", "currency_code": "EUR"}], updated_at="2026-12-01T00:00:00Z"),
               person(3, "Bob", balance=[{"amount": "-3.0", "currency_code": "USD"}], updated_at="2026-12-05T00:00:00Z"), person(4, "Bob", balance=[], updated_at="2020-01-01T00:00:00Z")]
    answer = lambda query, body: result["is"]
    return Site({
        SPLIT + "get_friends": {"friends": friends},
        SPLIT + "get_groups": {"groups": [{"id": 0, "name": "Non-group expenses"}, {"id": 7, "name": "Trip", "updated_at": "2026-12-10T00:00:00Z"}]},
        SPLIT + "get_current_user": {"user": me},
        SPLIT + "get_categories": {"categories": [{"id": 1, "name": "Food", "subcategories": [{"id": 12, "name": "Groceries"}]}, {"id": 2, "name": "Other"}]},
        SPLIT + "get_expenses": lambda q, _: {"expenses": [expense, odd, {**odd, "id": 52, "deleted_at": "2026-01-01"}] if q["limit"] == "250" else []},
        f"POST {SPLIT}create_expense": answer, f"POST {SPLIT}update_expense/50": answer, f"POST {SPLIT}delete_expense/50": answer,
    }, lambda query, headers: headers.get("authorization") == f"Bearer {SECRET}", (401, {"error": "Invalid API Request: you are not logged in"}))


def test_splitwise_add_expense(data):
    result = {"is": {"expenses": [{}], "errors": {}}}
    site = splitwise(result)
    with drive(data, "splitwise", site) as port:
        needs_key(port, site, "add-expense", "Add your Splitwise API key")
        _, view = port.open("add-expense", preferences={"personalAccessToken": "wrong"})
        assert "does not accept this API key" in shown(view)
        fails_and_recovers(port, site, "add-expense", "Анна Петрова", preferences=SPLIT_PREFS)
        session, view = port.open("add-expense", preferences=SPLIT_PREFS)
        assert titles(view) == ["Trip", "Bob", "Анна Петрова", "Bob"] and sections(view) == ["Recent", "Friends"]
        assert notes(view, "Анна Петрова") == ["owes you 12.50 EUR", "Dec 1, 2026"] and notes(view, "Bob")[0] == "you owe 3.00 USD"
        press(port, session, view, "Open in Browser", "Trip")
        assert opened(port) == "https://secure.splitwise.com/#/groups/7"

        view = press(port, session, view, "Add Expense", "Анна Петрова")
        assert fields(view)["currency"]["defaultValue"] == "KZT" and options(view["root"], "Form.Dropdown.Item") == ["", "12", "2"]
        good = {"description": "Обед", "category": "12", "date": "2026-12-24", "currency": "eur", "cost": "10,01"}
        for bad in [{"description": " "}, {"cost": "1.234,567"}, {"cost": "0"}, {"cost": LONG}, {"currency": "euro"}, {"date": ""}]:
            view = press(port, session, view, "Add Expense", **{**good, **bad})
            toast(view, "failure")
        assert site.sent == [] and asked_first(port) == []

        port.say["response"] = 0
        view = press(port, session, view, "Add Expense", **good)
        assert site.sent == [], "Nothing is sent after Cancel"
        assert "10.01 EUR" in asked_first(port)[0]["message"] and "will owe you 5.00 EUR" in asked_first(port)[0]["message"]
        port.say["response"] = 1
        result["is"] = {"errors": {"base": ["Cost is wrong"]}}
        view = press(port, session, view, "Add Expense", **good)
        assert "Cost is wrong" in toast(view, "failure")
        result["is"] = (502, "bad gateway")
        view = press(port, session, view, "Add Expense", **good)
        said = toast(view, "failure")
        assert "check your expenses before you try again" in said and len(site.sent) == 2, "Never repeated by itself"
        result["is"], site.sent[:] = {"expenses": [{}], "errors": {}}, []
        view = press(port, session, view, "Add Expense", **good)
        assert toast(view) == 'Added "Обед"' and "Trip" in titles(view)
        assert site.sent == [(SPLIT + "create_expense", {
            "description": "Обед", "cost": "10.01", "currency_code": "EUR", "date": "2026-12-24T12:00:00Z", "category_id": 12,
            "users__0__user_id": 1, "users__0__paid_share": "10.01", "users__0__owed_share": "5.01",
            "users__1__user_id": 2, "users__1__paid_share": "0.00", "users__1__owed_share": "5.00"})], site.sent

        site.sent.clear()
        view = press(port, session, view, "Add Expense", "Trip")
        press(port, session, view, "Add Expense", **{**good, "category": ""})
        assert site.sent == [(SPLIT + "create_expense", {"description": "Обед", "cost": "10.01", "currency_code": "EUR", "date": "2026-12-24T12:00:00Z",
                                                        "group_id": 7, "split_equally": True})], site.sent


def test_splitwise_list_expenses(data):
    result = {"is": {"expenses": [{}], "errors": {}}}
    site = splitwise(result)
    with drive(data, "splitwise", site) as port:
        needs_key(port, site, "list-expenses", "Add your Splitwise API key")
        fails_and_recovers(port, site, "list-expenses", "Ужин", preferences=SPLIT_PREFS)
        _, view = port.open("list-expenses", preferences={**SPLIT_PREFS, "loadingLimit": "100"})
        assert "There are no expenses yet" in shown(view)
        session, view = port.open("list-expenses", preferences=SPLIT_PREFS)
        meal = "Ужин 🍕"
        assert titles(view) == [meal, "Uneven"] and notes(view, meal) == ["you lent 5.00 EUR"]
        facts = labels(node(view, meal))
        assert (facts["Group"], facts["Paid By"], facts["Owed By"]) == ("Trip", ["Я 10.00 EUR"], ["Анна Петрова 5.00 EUR"]), facts
        assert facts["Last Changed"].endswith("by Анна Петрова")
        assert not offers(view, "Change Values", "Uneven") and not offers(view, "View Receipt", "Uneven")
        assert titles(port.search(session, "анна ужин")) == [meal]
        assert "No Expenses" in shown(port.search(session, LONG))
        view = port.search(session, "")
        press(port, session, view, "Open Expense in Splitwise", meal)
        assert opened(port) == "https://secure.splitwise.com/#/all/expenses/50"
        receipt = press(port, session, view, "View Receipt", meal)
        assert props(receipt)["markdown"] == "![Receipt](https://example.com/r%281%29.jpg)"
        view = back(port, session, receipt)

        form = press(port, session, view, "Change Values", meal)
        assert fields(form)["owes"]["defaultValue"] == ["Я", "Анна Петрова"] and fields(form)["paid"]["defaultValue"] == "Я"
        assert options(form["root"], "Form.TagPicker.Item") == ["Я", "Анна Петрова", "Bob", "Bob (2)"]
        good = {"description": "Ужин", "date": "2026-12-20", "cost": "10", "paid": "Bob", "owes": ["Я", "Анна Петрова", "Bob"]}
        for bad in [{"owes": []}, {"owes": ["Bob"]}, {"owes": ["Никто"]}, {"paid": ""}, {"cost": "x"}]:
            form = press(port, session, form, "Save Changes", **{**good, **bad})
            toast(form, "failure")
        port.say["response"] = 0
        form = press(port, session, form, "Save Changes", **good)
        assert site.sent == [] and "Paid by Bob" in asked_first(port)[-1]["message"]
        port.say["response"] = 1
        view = press(port, session, form, "Save Changes", **good)
        assert toast(view) == 'Saved "Ужин"' and titles(view)[0] == meal
        assert site.sent == [(SPLIT + "update_expense/50", {
            "description": "Ужин", "cost": "10.00", "group_id": 7,
            "users__0__user_id": 3, "users__0__paid_share": "10.00", "users__0__owed_share": "3.33",
            "users__1__user_id": 1, "users__1__paid_share": "0.00", "users__1__owed_share": "3.34",
            "users__2__user_id": 2, "users__2__paid_share": "0.00", "users__2__owed_share": "3.33"})], site.sent

        site.sent.clear()
        port.say["response"] = 0
        view = press(port, session, view, "Delete Expense", meal)
        assert site.sent == [] and "for everyone" in asked_first(port)[-1]["message"]
        port.say["response"], result["is"] = 1, {"success": False, "errors": {}}
        view = press(port, session, view, "Delete Expense", meal)
        assert "did not accept" in toast(view, "failure")
        result["is"] = {"success": True, "errors": {}}
        assert toast(press(port, session, view, "Delete Expense", meal)) == f'Deleted "{meal}"'
        assert [path for path, _ in site.sent] == [SPLIT + "delete_expense/50"] * 2


# --- Stock Lookup ---------------------------------------------------------------------------

def test_stock_lookup(data):
    prefs = {"apiKey": SECRET}

    def answer(query, _):
        if query["apikey"] != SECRET:
            return {"Error Message": f"the parameter apikey {query['apikey']} is invalid or missing."}
        if query["function"] == "SYMBOL_SEARCH":
            match = {"1. symbol": "TSCO.LON", "2. name": "Tesco & Сыновья", "4. region": "United Kingdom", "8. currency": "GBX"}
            return {"bestMatches": [match, {**match, "1. symbol": "NONE"}] if query["keywords"] == "tesco" else []}
        quote = {"02. open": "450", "03. high": "455.5", "04. low": "449", "05. price": "452.10", "06. volume": "1234567", "07. latest trading day": "2026-12-23",
                 "08. previous close": "450", "09. change": "2.10", "10. change percent": "0.4667%"}
        return {"Global Quote": quote if query["symbol"] == "TSCO.LON" else {}}

    site = Site({"www.alphavantage.co/query": answer})
    with drive(data, "stock-lookup", site) as port:
        session, view = port.open("stock-lookup")
        assert "Search for a Stock" in shown(view)
        view = port.search(session, "tesco")
        assert "free Alpha Vantage API key" in shown(view) and site.asked == []
        press(port, session, view, "Open Settings")
        press(port, session, view, "Get a Free API Key")
        assert opened(port).startswith("https://www.alphavantage.co/support/")
        session, _ = port.open("stock-lookup", preferences={"apiKey": "wrong"})
        assert "did not accept the API key" in shown(port.search(session, "tesco"))
        fails_and_recovers(port, site, "stock-lookup", "TSCO.LON", preferences=prefs, search="tesco")
        session, _ = port.open("stock-lookup", preferences=prefs)
        site.down = (200, {"Information": f"We have detected your API key as {SECRET} and our standard API rate limit is 25 requests per day."})
        assert "are used up" in shown(port.search(session, "tesco"))
        site.down = None
        assert "Nothing matches" in shown(port.search(session, LONG))
        view = port.search(session, "tesco")
        assert notes(view, "TSCO.LON") == ["GBX", "United Kingdom"]
        detail = press(port, session, view, "View TSCO.LON", "TSCO.LON")
        facts = labels(detail["root"])
        assert "452.10p" in markdown(detail) and "Dec 23, 2026" in markdown(detail)
        assert (facts["High"], facts["Volume"], facts["Change in Percent"]) == ("455.50p", "1,234,567", "+0.47%"), facts
        press(port, session, detail, "View on Yahoo Finance")
        assert opened(port) == "https://finance.yahoo.com/quote/TSCO.L"
        press(port, session, detail, "View on TradingView")
        assert opened(port) == "https://www.tradingview.com/symbols/TSCO/"
        view = back(port, session, detail)
        detail = press(port, session, view, "View NONE", "NONE")
        assert "no quote for this symbol" in shown(detail)
        back(port, session, detail)
        assert titles(port.search(session, "")) == ["NONE", "TSCO.LON"]
        _, view = port.open("stock-lookup")
        assert titles(view) == ["NONE", "TSCO.LON"], "Recent stocks are remembered"


# --- Stock Tracker --------------------------------------------------------------------------

YAHOO = "query1.finance.yahoo.com/"


def yahoo():
    quotes = {
        "AAPL": {"shortName": "Apple Inc.", "currency": "USD", "marketState": "POST", "regularMarketPrice": 340, "regularMarketChange": 1, "regularMarketChangePercent": 0.3,
                 "postMarketPrice": 342.43, "postMarketChange": 2, "postMarketChangePercent": 0.6, "marketCap": 4.9e12, "typeDisp": "Equity"},
        "TSCO.L": {"shortName": "Tesco", "currency": "GBp", "marketState": "REGULAR", "regularMarketPrice": 534.8, "regularMarketChange": -3, "regularMarketChangePercent": -0.56,
                   "marketCap": 3.4e10},
        "ТЕСТ": {"shortName": "Тест 🚀"},
    }
    login = {"crumb": "crumb1", "cookie": "A3=one; B=two", "opened": 0}

    def cookies(query, _):
        login["opened"] += 1
        return 404, "", {"Set-Cookie": "A3=one; Domain=.yahoo.com; Secure"}

    def quote(query, _):
        if query["crumb"] != login["crumb"]:
            return 401, {"finance": {"error": {"code": "Unauthorized"}}}
        return {"quoteResponse": {"result": [{"symbol": s, **quotes[s]} for s in reversed(query["symbols"].split(",")) if s in quotes]}}

    found = [{"symbol": s} for s in ["AAPL", "TSCO.L", "ТЕСТ", "AAPL"]] + [{"symbol": "x", "isYahooFinance": False}, {"name": "?"}]
    site = Site({"fc.yahoo.com/": cookies, YAHOO + "v1/test/getcrumb": lambda q, _: (200, login["crumb"]), YAHOO + "v7/finance/quote": quote,
                 YAHOO + "v1/finance/search": lambda q, _: {"quotes": found if q["q"] == "all" else []}})
    site.login = login
    return site


def test_stock_tracker_index(data):
    site = yahoo()
    with drive(data, "stock-tracker", site) as port:
        session, view = port.open("index")
        assert "No Favorites Yet" in shown(view) and site.asked == []
        fails_and_recovers(port, site, "index", "AAPL", search="all")
        assert "Nothing matches" in shown(port.search(session, LONG))
        view = port.search(session, "all")
        assert titles(view) == ["AAPL", "TSCO.L", "ТЕСТ"]
        assert notes(view, "AAPL") == ["After Hours", "$342.43"] and notes(view, "TSCO.L") == ["534.80p"] and notes(view, "ТЕСТ") == ["-"]
        facts = labels(node(view, "TSCO.L"))
        assert (facts["Change"], facts["Market Cap"], facts["Market"]) == ("-3.00p (-0.56%)", "\u00a334.0B", "Open"), facts
        press(port, session, view, "Open in Yahoo Finance", "TSCO.L")
        assert opened(port) == "https://finance.yahoo.com/quote/TSCO.L"
        for symbol in ["AAPL", "TSCO.L", "ТЕСТ"]:
            view = press(port, session, view, "Add to Favorites", symbol)
            assert "added to favorites" in toast(view)
        view = port.search(session, "")
        assert titles(view) == ["AAPL", "TSCO.L", "ТЕСТ"] and sections(view)[0].startswith("Favorites, updated")
        view = press(port, session, view, "Move Down in Favorites", "AAPL")
        assert titles(view) == ["TSCO.L", "AAPL", "ТЕСТ"]
        view = press(port, session, view, "Move Up in Favorites", "ТЕСТ")
        view = press(port, session, view, "Remove from Favorites", "AAPL")
        assert titles(view) == ["TSCO.L", "ТЕСТ"]

        # An expired session is renewed once; a refusal after that is shown.
        site.login["crumb"], before = "crumb2", site.login["opened"]
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["TSCO.L", "ТЕСТ"] and site.login["opened"] == before + 1
        site.table[YAHOO + "v7/finance/quote"] = (403, {})
        view = press(port, session, view, "Refresh")
        assert "refused the request" in shown(view) and site.login["opened"] == before + 2
        assert b"crumb" not in b"".join(f.read_bytes() for f in Path(data).rglob("*") if f.is_file()), "The session is not stored"


def test_stock_tracker_menubar(data):
    site = yahoo()
    with drive(data, "stock-tracker", site, TRAY) as port:
        _, reply = port.open("menubar")
        assert "stocks are now in" in json.dumps(reply)
        assert "No stocks yet" in entries(menus(port)[-1])[0] and "Open Stock Tracker" in entries(menus(port)[-1])
        assert ("host.background.retain", {"key": "menubar", "durable": True, "data": {}}) in port.calls
        session, _ = port.open("index")
        view = press(port, session, port.search(session, "all"), "Add to Menu Bar", "TSCO.L")
        assert toast(view) == "TSCO.L added to the menu bar" and notes(view, "TSCO.L")[0] == "\U0001f4cc"
        pump_until(port, lambda menu: menu["title"] == "TSCO.L 534.80p")
        press(port, session, view, "Add to Menu Bar", "AAPL")
        pump_until(port, lambda menu: any("AAPL: $342.43 (+0.60%)" in e for e in entries(menu)))
        click(port, "AAPL")
        assert ("host.shell.open", "https://finance.yahoo.com/quote/AAPL") in [(m, next(iter(p.values()))) for m, p in port.calls if m == "host.shell.open"]

        # Without a connection the last prices stay, with the reason.
        site.down = 503
        pump_until(port, lambda menu: any("Not updated" in e for e in entries(menu)))
        assert menus(port)[-1]["title"] == "TSCO.L 534.80p"
        site.down = None
        pump_until(port, lambda menu: not any("Not updated" in e for e in entries(menu)))
        port.effects["host.background.release"] = {"retained": True}
        click(port, "Remove This Item", error="could not remove")
        port.effects["host.background.release"] = {"retained": False}
        click(port, "Remove This Item")
        assert port.calls[-1] == ("host.tray.remove", {"resourceId": "menubar"})
    # After a restart of the app the menu returns.
    with drive(data, "stock-tracker", site, TRAY) as port:
        port.request("background.activate", key="menubar", data={})
        pump_until(port, lambda menu: menu["title"] == "TSCO.L 534.80p")


def test_stock_tracker_menubar_without_a_lease(data):
    with drive(data, "stock-tracker", yahoo(), {**TRAY, "host.background.retain": {"retained": False}}) as port:
        port.open("menubar", error="could not keep")
        assert port.calls[-1][0] == "host.tray.remove", "No frozen menu is left behind"


# --- Summation ------------------------------------------------------------------------------

def test_summation_index(data):
    held = {"selection": "1,200.5\n-3\nслово 🚀\n0.25", "clipboard": "1\n2"}
    effects = {"host.selection.read": lambda _: held["selection"], "host.clipboard.read": lambda _: held["clipboard"]}
    with drive(data, "summation", Site({}), effects) as port:
        session, view = port.open("index")
        assert "Sum of 3 numbers from the selected text" in props(view)["markdown"] and "1 line without a readable number" in props(view)["markdown"]
        press(port, session, view, "Copy Sum")
        assert copied(port) == "1197.75"
        press(port, session, view, "Copy Calculation")
        assert copied(port).splitlines()[-1] == "  1,197.75"
        for selection in ["", " \n ", Exception("no permission")]:
            held["selection"] = selection
            view = press(port, session, view, "Refresh")
            assert "2 numbers from the clipboard" in props(view)["markdown"], view
        for clipboard, said in [("", "Nothing is selected"), (None, "Nothing is selected"), (LONG, "no numbers"), ("9" * 30 + "\n0." + "1" * 30, "too large")]:
            held["clipboard"] = clipboard
            view = press(port, session, view, "Refresh")
            assert said in shown(view), shown(view)[:300]
        held["clipboard"] = "7"
        assert "Sum of 1 number from" in props(press(port, session, view, "Refresh"))["markdown"]


# --- Wise -----------------------------------------------------------------------------------

WISE = "wise.com/gateway/v3/quotes"


def wise():
    def option(way, gets, **extra):
        price = {"items": [{"type": "PAYIN", "value": {"amount": 6.11}}, {"type": "TRANSFERWISE", "value": {"amount": 1.48}}], "total": {"value": {"amount": 7.59}}}
        return {"payIn": way, "targetAmount": gets, "price": price, "formattedEstimatedDelivery": "in 8 hours", "disabled": False, **extra}

    def quote(_, body):
        if body["targetCurrency"] == "XXX":
            return 400, {"errors": [{"code": "CurrencyCode", "message": "That wasn't a valid code"}]}
        off = {"disabled": True, "disabledReason": {"message": "Limit | reached"}}
        ways = [option("BALANCE", 9, **off)] if body["sourceAmount"] > 1000 else [option("BALANCE", 9, **off), option("BANK_TRANSFER", 1843.54), option("VISA_CREDIT", 1700)]
        return {"rate": site.rate, "sourceAmount": body["sourceAmount"], "paymentOptions": ways}

    site = Site({f"POST {WISE}": quote})
    site.rate = 19.9496
    return site


def test_wise_quote(data):
    site, prefs = wise(), {"defaultTargetCurrency": "mxn"}
    with drive(data, "wise-quotes", site) as port:
        needs_key(port, site, "get-wise-quote", "Set the default target currency")
        fails_and_recovers(port, site, "get-wise-quote", "1,843.54", preferences=prefs)
        site.sent.clear()
        session, view = port.open("get-wise-quote", preferences={**prefs, "defaultAmount": "100"})
        assert site.sent == [(WISE, {"preferredPayIn": "DIRECT_DEBIT", "sourceCurrency": "USD", "targetCurrency": "MXN", "sourceAmount": 100.0})]
        assert "You send **$100.00**" in markdown(view) and "They get **MX$1,843.54**" in markdown(view)
        assert "| Visa credit | $7.59 | MX$1,700.00 | in 8 hours |" in markdown(view), markdown(view)
        facts = labels(view["root"])
        assert (facts["Payment Fee"], facts["Wise Fee"], facts["Total Fees"], facts["Rate"]) == ("$6.11", "$1.48", "$7.59", "1 USD = 19.9496 MXN"), facts
        press(port, session, view, "Copy Target Amount")
        assert copied(port) == "1843.54"
        press(port, session, view, "Start Transfer in Browser")
        assert opened(port) == "https://wise.com/send#/enterpayment"
        _, view = port.open("get-wise-quote", preferences=prefs, arguments={"amount": "5,000", "targetCurrency": "kzt"})
        assert "No way to pay" in markdown(view) and "Limit | reached" in markdown(view) and "Copy Target Amount" not in [a["title"] for a in view["actions"]]
        _, view = port.open("get-wise-quote", preferences=prefs, arguments={"targetCurrency": "xxx"})
        assert "does not know the currency XXX" in shown(view)
        count = len(site.sent)
        for arguments in [{"amount": "много 💰"}, {"amount": "-5"}, {"amount": LONG}, {"targetCurrency": "тенге"}]:
            _, view = port.open("get-wise-quote", preferences=prefs, arguments=arguments)
            assert "for example" in shown(view) and len(site.sent) == count


def test_wise_current_rate(data):
    site, prefs = wise(), {"defaultTargetCurrency": "mxn"}
    with drive(data, "wise-quotes", site, TRAY) as port:
        port.open("current-rate", error="Set the default target currency")
        site.down = 503
        port.open("current-rate", preferences=prefs)
        assert menus(port)[-1]["title"] == "Wise" and "503" in menus(port)[-1]["tooltip"]
        site.down = None
        pump_until(port, lambda menu: menu["title"] == "1 USD = 19.95 MXN")
        site.rate = 21
        pump_until(port, lambda menu: menu["title"] == "1 USD = 21.00 MXN")
        site.down = 503
        pump_until(port, lambda menu: any("Not updated" in e for e in entries(menu)))
        assert menus(port)[-1]["title"] == "1 USD = 21.00 MXN", "The last rate stays"
        site.down = None
        click(port, "Refresh Rate")
        assert "Get Wise Quote" in entries(menus(port)[-1])
        port.open("current-rate", preferences={"defaultTargetCurrency": "EUR"})
        assert menus(port)[-1]["title"] == "1 USD = 21.00 EUR"
        click(port, "Remove This Item")
        assert port.calls[-1] == ("host.tray.remove", {"resourceId": "current-rate"})
    with drive(data, "wise-quotes", site, TRAY) as port:
        port.request("background.activate", key="current-rate", data={})
        pump_until(port, lambda menu: menu["title"] == "1 USD = 21.00 EUR")


if __name__ == "__main__":
    run(globals())
