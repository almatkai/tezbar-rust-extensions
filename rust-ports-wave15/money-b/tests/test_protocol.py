"""Protocol tests for the money-b lane. Run through tools/verify.py."""
import base64
from contextlib import contextmanager
import json
from pathlib import Path
import sys
import time

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, run, titles, web  # noqa: E402

BINS = sys.argv[1]
HOST = {
    "host.shell.open": True,
    "host.clipboard.write": True,
    "host.settings.open": True,
    "host.window.visibility": True,
}
ADDRESS = "0xd8dA6BF26964aF9D7eEd9e03E53415D37aA96045"


@contextmanager
def port(slug, data, routes=None, **effects):
    """The extension with quiet host effects and, with `routes`, a local network."""
    effects = {**HOST, **{f"host.{name.replace('_', '.')}": effect for name, effect in effects.items()}}
    if routes is None:
        with Port(BINS, LANE, slug, data, effects) as p:
            yield p, []
        return
    with web(routes) as (origin, seen), Port(BINS, LANE, slug, data, effects, origin) as p:
        yield p, seen


def called(p, method):
    """What the extension asked the host to do, as text."""
    return [json.dumps(params, ensure_ascii=False) for name, params in p.calls if name == method]


def opened(p):
    return called(p, "host.shell.open")


def copied(p):
    return called(p, "host.clipboard.write")


def notice(view):
    return " ".join(e.get("title", "") for e in view.get("effects") or [])


def fields(view):
    """Form fields by id."""
    kinds = ["Form.TextField", "Form.TextArea", "Form.Dropdown"]
    return {props["id"]: props for kind in kinds for props in items(view, kind)}


def said(view):
    return {props.get("title"): props["text"] for props in items(view, "Form.Description")}


def choose(view):
    """The list dropdown on the right of the search bar."""
    return view["root"]["props"]["searchBarAccessory"]["props"]["actionId"]


def empty(view):
    return items(view, "List.EmptyView")[0]


def flaky(routes):
    """A network that is broken until `state["up"]` is set."""
    state = {"up": False}
    return state, lambda *call: routes(*call) if state["up"] else (503, "busy")


# --- average-saham-indonesia -------------------------------------------------------------------

def test_average_follows_the_typing(data):
    with port("average-saham-indonesia", data) as (p, _):
        session, view = p.open("average")
        assert "all four" in said(view)["Result"]
        typed = {"oldPrice": "106,97", "oldLot": "15", "newPrice": "80", "newLot": "10"}
        # All changes use the ids of the first drawing, as fast typing does.
        first = fields(view)
        for name, value in typed.items():
            view = p.act(session, first[name]["actionId"], value=value)
        assert said(view)["Average Price"] == "Rp96,18" and said(view)["Total Modal"] == "Rp240.455"
        assert "value" not in fields(view)["newLot"]
        p.act(session, action(view, "Copy Average Price"), **typed)
        assert "Rp96,18" in copied(p)[0]
        view = p.act(session, action(view, "Calculate"), **{**typed, "newLot": "1,5"})
        assert "whole number" in said(view)["Result"]
        view = p.act(session, action(view, "Clear"))
        assert fields(view)["oldPrice"]["value"] == "" and "all four" in said(view)["Result"]


# --- nif ----------------------------------------------------------------------------------------

COMPANY = {
    "nif": "500697256", "name": "EDP, S.A.", "valid": True, "is_active": False, "legal_regime": "Sociedade anónima",
    "share_capital": 418402162400, "description": "Energy [x](https://evil.example)", "email": "a@example.pt",
    "phone": "210000000", "website": "www.example.pt", "address_full": "Avenida 24 de Julho", "zip_code": "1249-300",
    "city": "Lisboa", "cae_list": ["35111", "70220"], "start_date": "1976-06-30",
}


def test_nif_checks_first_and_recovers(data):
    state, routes = flaky(lambda method, host, path, query, *_: (200, COMPANY if "500697256" in query else {"nif": "123456789", "valid": True}))
    with port("nif", data, routes) as (p, seen):
        session, view = p.open("nif")
        for text, title in [("50069", "Look up a company"), ("500697257", "This NIF is not valid"), ("abc", "Not a NIF")]:
            assert empty(p.search(session, text))["title"] == title
        assert not seen
        view = p.search(session, "PT 500 697 256")
        assert "HTTP 503" in empty(view)["description"]
        state["up"] = True
        view = p.act(session, action(view, "Refresh"))
        assert seen[-1][1:4] == ("nif.engino.pt", "/v1/get", "nif=500697256")
        assert titles(view) == ["EDP, S.A."]
        view = p.act(session, action(view, "Show Details"))
        text = view["root"]["props"]["markdown"]
        assert "4,184,021,624" in text.replace("\\", "") and "\\[x\\]" in text
        labels = {row["title"]: row["text"] for row in items(view, "Detail.Metadata.Label")}
        assert labels["City"] == "Lisboa" and "Status" not in labels
        p.act(session, action(view, "Open Website"))
        p.act(session, action(view, "Copy NIF"))
        assert "https://www.example.pt" in opened(p)[0] and "500697256" in copied(p)[0]
        assert titles(p.act(session, view["root"]["props"]["backActionId"])) == ["EDP, S.A."]
        assert titles(p.search(session, "123456789")) == ["Valid NIF"]


# --- ducat --------------------------------------------------------------------------------------

def test_ducat_reports_only_real_success(data):
    answers = [(400, {"error": "x"}), (401, {}), (200, "<html>"), (200, {"success": False}), (200, {"success": True})]
    routes = lambda *_: answers.pop(0)
    key = {"integrationKey": "secret-key"}
    with port("ducat", data, routes) as (p, seen):
        ask = lambda **more: p.open("record-transaction", arguments={"query": "spent 8.75 on coffee"}, **more)
        ask(error="Add your Ducat integration key")
        assert called(p, "host.settings.open") and not seen
        for error in ["differently", "rejected the integration key", "Check your transactions", "could not understand"]:
            ask(preferences=key, error=error)
        _, reply = ask(preferences=key)
        assert (reply["mode"], reply["message"]) == ("no-view", "Transaction added")
        method, host, path, _, headers, body = seen[-1]
        assert (method, host, path) == ("POST", "web.ducat.money", "/api/transactions/smart")
        assert {k.lower(): v for k, v in headers.items()}["ducat-integration-key"] == "secret-key"
        assert json.loads(body) == {"query": "spent 8.75 on coffee"} and len(seen) == 5


# --- bcassessment -------------------------------------------------------------------------------

def test_bcassessment_finds_an_address(data):
    found = [{"label": "1055 GEORGIA ST W VANCOUVER", "value": "RDAwMDFTOUU5Rw==", "gid": None}, {"label": "bad", "value": "../x"}]
    state, routes = flaky(lambda method, host, path, query, *_: (200, found if "GEORGIA" in query else []))
    with port("bcassessment", data, routes) as (p, seen):
        session, view = p.open("search-address", arguments={"address": "1055 GEORGIA"})
        assert empty(view)["title"] == "Search failed" and view["root"]["props"]["searchText"] == "1055 GEORGIA"
        state["up"] = True
        view = p.act(session, action(view, "Refresh"))
        assert seen[-1][1:4] == ("www.bcassessment.ca", "/Property/Search/GetByAddress", "addr=1055%20GEORGIA")
        assert titles(view) == ["1055 GEORGIA ST W VANCOUVER"]
        p.act(session, action(view, "Open Property"))
        p.act(session, action(view, "Copy Property ID"))
        assert "https://www.bcassessment.ca/Property/Info/RDAwMDFTOUU5Rw==" in opened(p)[0]
        assert "RDAwMDFTOUU5Rw==" in copied(p)[0]
        requests = len(seen)
        assert empty(p.search(session, "10"))["title"] == "Search BC Assessment" and len(seen) == requests
        assert empty(p.search(session, "nowhere"))["title"] == "No matching addresses"


# --- vietqr-transfer ----------------------------------------------------------------------------

def test_vietqr_makes_a_code(data):
    svg = '<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><rect width="4" height="4"/></svg>'

    def network(method, host, path, query, *_):
        if host == "api.vietqr.io":
            return 200, {"data": [{"bin": "970436", "shortName": "Vietcombank"}, {"bin": "970422", "shortName": "MBBank"}]}
        return (200, svg) if "970436" in path else (404, "none")

    state, routes = flaky(network)
    with port("vietqr-transfer", data, routes) as (p, seen):
        session, view = p.open("transfer-qr-generator")
        assert empty(view)["title"] == "Could not load the banks"
        state["up"] = True
        view = p.act(session, action(view, "Refresh"))
        assert titles(view, "Form.Dropdown.Item")[:2] == ["Vietcombank", "MBBank"]
        typed = {"bank": "970436", "account": "0123 456 789", "amount": "50.000", "memo": "tiền & cà phê", "template": "compact"}
        requests = len(seen)
        view = p.act(session, action(view, "Generate QR Code"), **{**typed, "account": "12a"})
        assert "digits" in fields(view)["account"]["error"] and fields(view)["memo"]["value"] == typed["memo"]
        assert len(seen) == requests
        view = p.act(session, action(view, "Generate QR Code"), **{**typed, "bank": "970422"})
        assert "cannot make a code" in notice(view) and fields(view)["bank"]["value"] == "970422"
        view = p.act(session, action(view, "Generate QR Code"), **typed)
        assert seen[-1][2] == "/image/970436-0123456789-compact.png" and seen[-1][3].startswith("amount=50000&addInfo=ti%E1")
        assert base64.b64encode(svg.encode()).decode() in view["root"]["props"]["markdown"]
        labels = {row["title"]: row["text"] for row in items(view, "Detail.Metadata.Label")}
        assert labels["Amount"] == "50.000 ₫" and labels["Bank"] == "Vietcombank"
        p.act(session, action(view, "Copy QR Image Link"))
        p.act(session, action(view, "Open in Browser"))
        assert "img.vietqr.io/image/970436" in copied(p)[0] and "img.vietqr.io/image/970436" in opened(p)[0]
        view = p.act(session, action(view, "Edit Details"))
        assert fields(view)["account"]["value"] == "0123456789"


# --- maybe --------------------------------------------------------------------------------------

MAYBE = {"maybe_url": "http://maybe.home:3000/", "api_key": "secret-key"}


class MaybeServer:
    def __init__(self):
        self.up, self.rows = False, [
            {"id": f"t{n}", "date": f"2026-01-{n:02}", "amount": f"-${n}.00", "currency": "USD", "name": f"Shop {n}",
             "notes": "", "classification": "expense", "account": {"id": "a1", "name": "Checking"},
             "category": {"name": "Food"} if n % 2 else None} for n in range(1, 31)]
        self.bodies, self.refuse = [], False

    def __call__(self, method, host, path, query, headers, body):
        if not self.up:
            return 500, "broken"
        assert {k.lower(): v for k, v in headers.items()}["x-api-key"] == "secret-key"
        if path == "/api/v1/accounts":
            accounts = [{"id": "a1", "name": "Checking", "balance": "$1,200.50", "currency": "USD", "classification": "asset", "account_type": "depository"},
                        {"id": "a2", "name": "Visa", "balance": "$80.00", "currency": "USD", "classification": "liability", "account_type": "credit_card"}]
            return 200, {"accounts": accounts, "pagination": {"page": 1, "per_page": 25, "total_count": 2, "total_pages": 1}}
        if method == "GET":
            page = int(dict(part.split("=") for part in query.split("&"))["page"])
            rows = [] if "account_id=a2" in query else self.rows
            pages = -(-len(rows) // 25)
            return 200, {"transactions": rows[(page - 1) * 25:page * 25], "pagination": {"page": page, "per_page": 25, "total_count": len(rows), "total_pages": pages}}
        if method == "DELETE":
            self.rows = [row for row in self.rows if row["id"] != path.rsplit("/", 1)[1]]
            return 200, {"message": "Deleted"}
        self.bodies.append(json.loads(body))
        if self.refuse:
            return 422, {"error": "validation_failed", "message": "Bad date", "errors": ["Date is too old"]}
        self.rows.append({"id": "new", "date": "2026-02-01", "amount": "-$5.00", "name": "Tea", "account": {"id": "a1", "name": "Checking"}, "category": None})
        return 201, self.rows[-1]


def test_maybe_accounts(data):
    server = MaybeServer()
    with port("maybe", data, server) as (p, seen):
        session, view = p.open("search-accounts")
        assert empty(view)["title"] == "Connect Maybe" and not seen
        p.act(session, action(view, "Open Settings"))
        assert called(p, "host.settings.open")
        session, view = p.open("search-accounts", preferences=MAYBE)
        assert "HTTP 500" in empty(view)["description"]
        server.up = True
        view = p.act(session, action(view, "Refresh"))
        assert titles(view, "List.Section") == ["Depository", "Credit card"] and titles(view) == ["Checking", "Visa"]
        p.act(session, action(view, "Open in Browser", items(view)[1]))
        assert "http://maybe.home:3000/accounts/a2" in opened(p)[0]


def test_maybe_transactions(data):
    server, answer = MaybeServer(), {"response": 0}
    server.up = True
    with port("maybe", data, server, dialog_confirm=lambda _: answer) as (p, seen):
        session, view = p.open("search-transactions", preferences=MAYBE)
        assert len(items(view)) == 25 and view["root"]["props"]["pagination"]["hasMore"]
        view = p.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        assert len(items(view)) == 30 and not view["root"]["props"]["pagination"]["hasMore"]
        assert titles(view)[0] == "Shop 30"

        delete = action(view, "Delete Transaction", items(view)[0])
        p.act(session, delete)
        assert not [call for call in seen if call[0] == "DELETE"]
        answer["response"] = 1
        view = p.act(session, delete)
        assert [call[2] for call in seen if call[0] == "DELETE"] == ["/api/v1/transactions/t30"]
        assert titles(view)[0] == "Shop 29" and notice(view) == "Transaction deleted"

        view = p.act(session, choose(view), value="a2")
        assert "account_id=a2" in seen[-1][3] and empty(view)["title"] == "No transactions"
        view = p.act(session, action(view, "New Transaction"))
        assert fields(view)["account"]["value"] == "a2" and len(fields(view)["date"]["value"]) == 10
        typed = {"description": "Tea", "account": "a1", "amount": "5,0", "currency": "", "date": "2026-02-01", "notes": ""}
        view = p.act(session, action(view, "Create Transaction"), **typed)
        assert "digits" in fields(view)["amount"]["error"] and not server.bodies
        typed["amount"], server.refuse = "5.00", True
        view = p.act(session, action(view, "Create Transaction"), **typed)
        assert "Date is too old" in notice(view) and fields(view)["description"]["value"] == "Tea"
        server.refuse = False
        view = p.act(session, action(view, "Create Transaction"), **typed)
        assert notice(view) == "Transaction created" and len(server.bodies) == 2
        assert server.bodies[-1] == {"transaction": {"description": "Tea", "account_id": "a1", "amount": "5.00", "date": "2026-02-01"}}


# --- evm-toolkit --------------------------------------------------------------------------------

def test_evm_commands_open_the_copied_text(data):
    clip = {}
    with port("evm-toolkit", data, clipboard_read=lambda _: clip["text"]) as (p, _):
        for command, text, arguments, link in [
            ("explorer", ADDRESS, {}, f"https://basescan.org/address/{ADDRESS}"),
            ("explorer", "0x" + "ab" * 32, {"network": "10"}, "https://optimistic.etherscan.io/tx/0x" + "ab" * 32),
            ("explorer", "123", {"network": "324"}, "https://explorer.zksync.io/batch/123"),
            ("arkham", ADDRESS, {}, f"https://intel.arkm.com/explorer/address/{ADDRESS}"),
            ("metasleuth", ADDRESS, {"network": "bsc"}, f"https://metasleuth.io/result/bsc/{ADDRESS}"),
            ("bubblemaps", ADDRESS, {}, f"https://v2.bubblemaps.io/map?address={ADDRESS}&chain=base"),
            ("code", ADDRESS, {"network": "1"}, f"https://etherscan.deth.net/address/{ADDRESS}"),
            ("debank", ADDRESS, {}, f"https://debank.com/profile/{ADDRESS}"),
            ("zerion", ADDRESS, {}, f"https://app.zerion.io/{ADDRESS}/overview"),
            ("eip", "", {"eip": "1559"}, "https://eips.ethereum.org/EIPS/eip-1559"),
            ("repository", "https://github.com/a/b", {}, "https://github.dev/a/b"),
        ]:
            clip["text"] = text
            _, reply = p.open(command, arguments=arguments, preferences={"defaultNetwork": "8453"})
            assert reply["mode"] == "no-view" and link in opened(p)[-1], (command, opened(p)[-1])
        count = len(opened(p))
        clip["text"] = "correct horse"
        for command in ["explorer", "arkham", "repository"]:
            p.open(command, error="Clipboard: ")
        clip["text"] = ""
        p.open("debank", error="The clipboard has no text")
        p.open("eip", arguments={"eip": "x"}, error="An EIP number")
        assert len(opened(p)) == count


def test_evm_hub_and_simulation(data):
    clip = {"text": ADDRESS}
    with port("evm-toolkit", data, clipboard_read=lambda _: clip["text"]) as (p, _):
        session, view = p.open("toolkit")
        assert titles(view, "List.Section") == ["Explore", "Intel", "Profiles", "Tools", "Reference"]
        assert len(items(view)) == 10
        view = p.act(session, action(view, "Open Explorer"))
        assert fields(view)["input"]["value"] == ADDRESS
        view = p.act(session, action(view, "Open Explorer"), input="nonsense", network="10")
        assert fields(view)["input"]["error"] and fields(view)["network"]["value"] == "10" and not opened(p)
        view = p.act(session, action(view, "Open Explorer"), input="77", network="10")
        assert "https://optimistic.etherscan.io/block/77" in opened(p)[0]
        assert len(items(p.act(session, view["root"]["props"]["backActionId"]))) == 10

        # 32 bytes can be a private key, so they never fill the form.
        clip["text"] = "0x" + "ab" * 32
        session, view = p.open("simulate")
        assert fields(view)["to"]["value"] == "" and fields(view)["calldata"]["value"] == ""
        typed = {"to": ADDRESS, "calldata": "0xa9059cbb", "network": "137", "from": "", "value": "1.5"}
        view = p.act(session, action(view, "Open Simulation"), **typed)
        assert "digits" in fields(view)["value"]["error"]
        p.act(session, action(view, "Open Simulation"), **{**typed, "value": "123456789012345678901234567890"})
        assert "network=137&value=123456789012345678901234567890" in opened(p)[-1]


# --- wlthy --------------------------------------------------------------------------------------

WLTHY = {"apiKey": "wlthy_rest_secret"}


class Wlthy:
    def __init__(self):
        self.up, self.worth = True, 1_740_000

    def __call__(self, method, host, path, query, headers, body):
        if not self.up:
            return 503, "busy"
        if {k.lower(): v for k, v in headers.items()}.get("authorization") != "Bearer wlthy_rest_secret":
            return 401, {}
        path = path.removeprefix("/api/v1/rest")
        if path == "/dashboard":
            return 200, {"net_worth_usd": self.worth, "total_assets_usd": 2_000_000, "total_debts_usd": 260_000, "delta_1d_usd": 1200,
                         "delta_1d_pct": 0.07, "delta_30d_usd": -8000, "delta_30d_pct": -0.5, "asset_count": 201, "debt_count": 1, "unvalued_count": 2}
        if path == "/allocation":
            rows = {"class": "real_estate", "currency": "EUR"}
            return 200, {"total_usd": 100, "rows": [{"category": rows[query.split("=")[1]], "value_usd": 100, "pct": 100}]}
        if path == "/holdings/by-country":
            return 200, {"total_assets_usd": 2_000_000, "total_debts_usd": 260_000, "total_net_usd": 1_740_000, "rows": [
                {"country": "US", "assets_usd": 500_000, "debts_usd": 0, "net_usd": 500_000, "asset_pct": 25},
                {"country": "PT", "assets_usd": 1_500_000, "debts_usd": 260_000, "net_usd": 1_240_000, "asset_pct": 75}]}
        if path == "/assets":
            offset = int(query.split("offset=")[1])
            rows = [{"id": str(n), "name": f"Asset {n}", "type": "stock", "quantity": 2, "value_usd": n, "currency": "USD", "valuation_status": "ok"} for n in range(201)]
            return 200, {"assets": rows[offset:offset + 200], "total": 201}
        return 200, {"count": 1, "debts": [{"id": "d", "name": "Home loan", "type": "mortgage", "balance_native": 240000, "currency": "EUR", "balance_usd": 260000, "country": "PT"}]}


def test_wlthy_lists(data):
    server = Wlthy()
    with port("wlthy", data, server) as (p, seen):
        session, view = p.open("net-worth")
        assert "API key" in empty(view)["description"] and not seen
        _, view = p.open("net-worth", preferences={"apiKey": "other"})
        assert "rejected the key" in empty(view)["description"]
        server.up = False
        for command in ["net-worth", "allocation", "by-country", "assets", "debts"]:
            server.up = False
            session, view = p.open(command, preferences=WLTHY)
            assert "HTTP 503" in empty(view)["description"], command
            server.up = True
            view = p.act(session, action(view, "Refresh"))
            if command == "net-worth":
                assert "# $1,740,000" in view["root"]["props"]["markdown"] and "2 assets have no value" in view["root"]["props"]["markdown"]
                labels = {row["title"]: row["text"] for row in items(view, "Detail.Metadata.Label")}
                assert labels["Today"] == "▲ $1.2K (0.07%)" and labels["Past 30 Days"] == "▼ -$8.0K (-0.50%)"
                p.act(session, action(view, "Open Dashboard"))
                assert "https://wlthy.io/networth" in opened(p)[-1]
            elif command == "allocation":
                assert titles(view) == ["Real estate", "Total"]
                view = p.act(session, choose(view), value="currency")
                assert titles(view)[0] == "EUR" and seen[-1][3] == "by=currency"
            elif command == "by-country":
                assert [t.split()[-1] for t in titles(view)] == ["PT", "US", "worth"]
                assert items(view)[0]["subtitle"] == "$1,500,000 assets − $260,000 debt"
            elif command == "assets":
                assert titles(view, "List.Section") == ["201 assets"] and titles(view)[0] == "Asset 200"
            else:
                assert items(view)[0]["subtitle"] == "240,000 EUR"
                p.act(session, action(view, "Copy Balance"))
                assert "$260,000" in copied(p)[-1]


def until(check, p, seconds=10):
    """Lets background work run. A harmless request makes the harness serve its host calls."""
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        p.open("net-worth")
        if check():
            return
        time.sleep(0.05)
    raise AssertionError("This did not happen in the background")


def test_wlthy_menu_bar(data):
    server = Wlthy()
    tray = {
        "tray_set": True, "tray_remove": True,
        "background_retain": lambda q: {"retained": True, "key": q["key"]},
        "background_release": lambda q: {"retained": False, "key": q["key"]},
    }
    command = "net-worth-menu-bar"
    trays = lambda p: [params for name, params in p.calls if name == "host.tray.set"]
    click = lambda p, item: p.request("background.event", resourceId=command, actionId=item)
    with port("wlthy", data, server, **tray) as (p, _):
        p.open(command, error="Add your wlthy API key")
        _, reply = p.open(command, preferences=WLTHY)
        assert reply["mode"] == "no-view" and trays(p)[-1]["title"] == "$1.74M"
        assert any("▲ $1.2K" in item["title"] for item in trays(p)[-1]["items"])
        server.worth = 1_800_000
        until(lambda: trays(p)[-1]["title"] == "$1.80M", p)
        server.up = False
        until(lambda: trays(p)[-1]["title"] == "wlthy", p)
        server.up = True
        until(lambda: trays(p)[-1]["title"] == "$1.80M", p)
        click(p, "open")
        click(p, "settings")
        assert "https://wlthy.io/networth" in opened(p)[-1] and called(p, "host.settings.open")
    assert not [f for f in data.rglob("*") if f.is_file() and b"wlthy_rest_secret" in f.read_bytes()]
    # After a restart the app only hands back the key of the lease.
    with port("wlthy", data, server, **tray) as (p, _):
        p.request("background.activate", key=command, data={})
        assert trays(p)[-1]["title"] == "$1.80M"
        click(p, "remove")
        assert called(p, "host.background.release") and called(p, "host.tray.remove")
        p.request("background.activate", key=command, data={}, error="once again")


# --- near-rewards -------------------------------------------------------------------------------

NEAR = 10 ** 24
POOL = "example.poolv1.near"


class Near:
    """A lockup account that earned 40 NEAR, 2 of them in this epoch, and one that stakes directly."""

    def __init__(self):
        self.first_down, self.price = True, "2.50000000"

    def view(self, contract, method, block):
        past = block is not None
        if contract == POOL:
            staked = 1038 * NEAR if past else 1040 * NEAR
            return {"account_id": "x", "staked_balance": str(staked), "unstaked_balance": "5" + "0" * 23, "can_withdraw": True}
        if method == "ft_balance_of":
            return "1500000" if contract == "usdt.tether-token.near" else "0"
        if contract == "abc.lockup.near":
            return {"get_staking_pool_account_id": POOL, "get_locked_amount": str(1005 * NEAR), "get_liquid_owners_balance": str(3 * NEAR)}[method]
        return None

    def __call__(self, method, host, path, query, headers, body):
        if host == "api.binance.com":
            return (200, {"symbol": "NEARUSDT", "price": self.price}) if self.price else (451, {})
        if host == "free.rpc.fastnear.com" and self.first_down:
            return 502, "<html>"
        ask = json.loads(body)
        params = ask["params"]
        done = lambda result: (200, {"jsonrpc": "2.0", "id": ask["id"], "result": result})
        fail = lambda name: (200, {"jsonrpc": "2.0", "id": ask["id"], "error": {"code": -32000, "cause": {"name": name}}})
        if ask["method"] == "block":
            return done({"header": {"height": 121_600}})
        if ask["method"] == "validators":
            return done({"epoch_start_height": 100_000})
        if ask["method"] == "EXPERIMENTAL_protocol_config":
            return done({"epoch_length": 43_200})
        account, block = params["account_id"], params.get("block_id")
        if block == 99_994:
            return fail("UNKNOWN_BLOCK")
        if params["request_type"] == "view_account":
            if account == "nobody.near":
                return fail("UNKNOWN_ACCOUNT")
            code = "7TV" if account == "abc.lockup.near" else "1" * 32
            return done({"amount": str(5 * NEAR), "code_hash": code})
        value = self.view(account, params["method_name"], block)
        if value is None:
            return done({"error": "MethodNotFound"})
        return done({"result": list(json.dumps(value).encode())})


def rows(view):
    return {row["title"]: (row["subtitle"], row.get("accessories", [{}])[0].get("text", "")) for row in items(view)}


def test_near_rewards_of_a_lockup(data):
    server = Near()
    with port("near-rewards", data, server) as (p, seen):
        session, view = p.open("near-rewards")
        check = lambda view, account, pool="", **more: p.act(session, action(view, "Check Rewards & Balance"), accountId=account, stakingPool=pool, **more)
        view = check(view, "Bad Name")
        assert "Use 2 to 64" in fields(view)["accountId"]["error"] and not seen
        view = check(view, "nobody.near")
        assert "does not exist" in notice(view) and fields(view)["accountId"]["value"] == "nobody.near"
        view = check(view, " abc.lockup.near ")
        shown = rows(view)
        assert shown["Native Balance"] == ("5.00 NEAR", "≈ $12.50") and shown["Liquid Balance"][0] == "3.00 NEAR"
        assert shown["Total Rewards"] == ("40.50 NEAR", "≈ $101.25") and shown["This Epoch Reward"] == ("+2.00 NEAR", "≈ $5.00")
        assert shown["Pool Account"][0] == POOL and shown["Can Withdraw"][0] == "Yes" and shown["Locked Amount"][0] == "1,005.00 NEAR"
        assert shown["USDT"][0] == "1.50 USDT" and "USDC" not in shown
        assert shown["Epoch Progress"] == ("50% █████░░░░░", "21,600 of 43,200 blocks") and shown["NEAR Price"][0] == "$2.5000"
        p.act(session, action(view, "Copy Total Rewards"))
        assert "40.50 NEAR" in copied(p)[0]
        view = p.act(session, action(view, "Save Account"))
        assert notice(view) == "Account saved"
        # Without a price the amounts stay and no zero appears.
        server.price = None
        view = p.act(session, action(view, "Refresh"))
        assert rows(view)["Native Balance"] == ("5.00 NEAR", "Price not available")
    with port("near-rewards", data, server) as (p, _):
        session, view = p.open("near-rewards")
        saved = fields(view)["savedAccount"]
        assert titles(view, "Form.Dropdown.Item") == ["Enter a new account", "abc.lockup.near"]
        view = p.act(session, saved["actionId"], value="abc.lockup.near")
        assert fields(view)["accountId"]["value"] == "abc.lockup.near"


def test_near_rewards_of_a_direct_stake(data):
    server = Near()
    with port("near-rewards", data, server) as (p, _):
        session, view = p.open("near-rewards")
        view = p.act(session, action(view, "Check Rewards & Balance"), accountId="alice.near", stakingPool="missing.near")
        assert "staking pool did not accept" in notice(view)
        view = p.act(session, action(view, "Check Rewards & Balance"), accountId="alice.near", stakingPool=POOL)
        shown = rows(view)
        assert shown["Total in Pool"][0] == "1,040.50 NEAR" and shown["Change This Epoch"][0] == "+2.00 NEAR"
        assert "Total Rewards" not in shown and "Locked Amount" not in shown
        view = p.act(session, view["root"]["props"]["backActionId"])
        assert fields(view)["stakingPool"]["value"] == POOL


# --- kurslog ------------------------------------------------------------------------------------

def direction(start, end, rate, tags=()):
    return {"from_currency": start, "to_currency": end, "from_name_en": start.replace("-", " ").upper(), "to_name_en": end.replace("-", " ").upper(),
            "from_currency_name": "USDT", "to_currency_name": "UAH", "from_icon_img": "/assets/icons/a.png", "rate_in": 1, "rate_out": rate,
            "from_tags": [{"id": t, "name_en": f"Tag {t}"} for t in tags], "to_tags": []}


def offer(number, name, rate, score, badge, **more):
    return {"exchanger_id": number, "exchanger_name": name, "exchanger_rating": 4.5, "exchanger_internal_url": name.lower(), "exchanger_trust_score_total": score,
            "trust_status_css_class": badge, "trust_status_explanation": "<p>Known <b>since</b> 2015</p>",
            "rates": [{"id": number, "rate_in": 1, "rate_out": rate, "from_currency_name": "USDT", "to_currency_name": "UAH", "params": "manual,floating", **more}]}


def kurslog(method, host, path, query, headers, body):
    path = path.removeprefix("/api")
    answers = {
        "/raycast/directions/popular": [direction("usdt-trc20", "monobank-uah", 46.6, [2]), direction("usdt-trc20", "cash-uah", 45.0, [2]), direction("btc", "monobank-uah", 4_000_000)],
        "/raycast/exchangers/list": [
            {"name": name, "internal_url": name.lower(), "status": status, "average_rating": 4.9, "trust_score_total": score, "pairs_count": 1200, "review_count": 10,
             "problem_count": 0, "trust_status_css_class": "gold_status_badge", "trust_status_explanation": "Good"}
            for name, status, score in [("Alpha", "active", 5), ("Beta", "active", 9), ("Gamma", "closed", 1)]],
        "/rates/direction/usdt-trc20-to-monobank-uah": {"exchangers": [offer(1, "Alpha", 46.6, 5, "gold_status_badge", max_amount=100), offer(2, "Beta", 46.5, 9, "diamond_status_badge")]},
        "/rates/direction/monobank-uah-to-usdt-trc20": {"exchangers": []},
        "/rates/direction/usdt-trc20-to-cash-uah": {"exchangers": [offer(1, "Alpha", 45.0, 5, "")]},
        "/raycast/currencies/list": [{"url": url, "name_en": url.upper(), "currency_name": unit, "has_rates": True, "popularity_from": 1, "popularity_to": 1, "tags": [{"name_en": unit}]}
                                     for url, unit in [("usdt-trc20", "USDT"), ("monobank-uah", "UAH"), ("cash-uah", "UAH")]],
        "/raycast/currencies/pairs": [{"from": "usdt-trc20", "to": "monobank-uah"}, {"from": "monobank-uah", "to": "usdt-trc20"}, {"from": "usdt-trc20", "to": "cash-uah"}],
        "/raycast/rates/usdt-trc20-to-monobank-uah/top": {"rates": [{"rate_in": 1, "rate_out": 46.6}]},
        "/raycast/rates/monobank-uah-to-usdt-trc20/top": {"rates": [{"rate_in": 46.6, "rate_out": 1}]},
        "/raycast/rates/usdt-trc20-to-cash-uah/top": {"rates": [{"rate_in": 1, "rate_out": 45}]},
        "/raycast/countries/list": [{"id": 5, "code": "PL", "name_en": "Poland", "url": "poland"}, {"id": 1, "code": "UA", "name_en": "Ukraine", "url": "ukraine"}],
        "/raycast/cities/by-direction/usdt-trc20-to-cash-uah": [{"id": 1, "name_en": "Warsaw", "url": "warsaw"}] if query == "country_id=5" else [{"id": 2, "name_en": "Kyiv", "url": "kyiv"}, {"id": 3, "name_en": "Lviv", "url": "lviv"}],
    }
    return (200, answers[path]) if path in answers else (404, {})


def test_kurslog_rates(data):
    state, routes = flaky(kurslog)
    with port("kurslog", data, routes) as (p, seen):
        session, view = p.open("exchange-rates")
        assert "HTTP 503" in empty(view)["description"]
        state["up"] = True
        view = p.act(session, action(view, "Refresh"))
        assert titles(view, "List.Section") == ["Popular"] and items(view)[0]["subtitle"] == "1 USDT ≈ 46.60 UAH"
        view = p.act(session, choose(view), value="2")
        assert len(items(view)) == 2
        view = p.act(session, choose(view), value="all")
        view = p.act(session, action(view, "Add to Favorites", items(view)[0]))
        assert notice(view) == "Added to favorites" and titles(view, "List.Section") == ["Favorites", "Popular"]

        state["up"] = False
        view = p.act(session, action(view, "Rates", items(view)[0]))
        assert empty(view)["title"] == "Could not load the rates"
        state["up"] = True
        view = p.act(session, action(view, "Refresh"))
        assert titles(view) == ["Alpha", "Beta"]
        view = p.act(session, choose(view), value="rating")
        assert titles(view) == ["Beta", "Alpha"]
        view = p.act(session, action(view, "Enter Amount"))
        view = p.act(session, action(view, "Use Amount"), amount="1,000")
        assert "Enter a number" in fields(view)["amount"]["error"]
        view = p.act(session, action(view, "Use Amount"), amount="1000")
        card = items(view, "List.Item.Detail")[-1]["markdown"].replace("\\", "")
        assert titles(view) == ["Beta", "Alpha"] and "does not take this amount" in card and "Largest amount: 100 USDT" in card
        assert "Known since 2015" in card
        p.act(session, action(view, "Exchange", items(view)[0]))
        assert "amount=1000&exchange_id=2&lang=en" in opened(p)[-1]
        p.act(session, action(view, "Copy Rate", items(view)[0]))
        assert "1 000 USDT ≈ 46 500 UAH" in copied(p)[-1]

        view = p.act(session, action(view, "Swap Currencies"))
        assert empty(view)["title"] == "No rates available"
        view = p.act(session, view["root"]["props"]["backActionId"])
        view = p.act(session, action(view, "Hide Exchanger", items(view)[1]))
        assert titles(view) == ["Beta"]
        view = p.act(session, action(view, "Add Favorite"))
        view = p.act(session, view["root"]["props"]["backActionId"])
        assert view["title"] == "Exchange Rates"

        session, view = p.open("exchangers")
        assert titles(view, "List.Section") == ["Active (1)", "Inactive (1)", "Hidden (1)"]
        view = p.act(session, action(view, "Show Exchanger"))
        assert titles(view)[:2] == ["Beta", "Alpha"]

        session, view = p.open("favorites")
        assert titles(view, "List.Section") == ["Directions", "Exchangers"]
        for _ in range(2):
            view = p.act(session, action(view, "Remove from Favorites"))
        assert empty(view)["title"] == "No favorites yet"

        session, view = p.open("quick-search")
        assert titles(p.search(session, "mono trc20")) == ["USDT TRC20 → MONOBANK UAH"]
        assert empty(p.search(session, "nothing like it"))["title"] == "No matching direction"


def test_kurslog_check_rate(data):
    state, routes = flaky(kurslog)
    with port("kurslog", data, routes) as (p, seen):
        session, view = p.open("check-rate")
        assert empty(view)["title"] == "Could not load the currencies"
        state["up"] = True
        view = p.act(session, action(view, "Refresh"))
        ids = {name: props["actionId"] for name, props in fields(view).items()}
        view = p.act(session, action(view, "Check Rates"), **{"from": "", "to": "", "fromAmount": "", "toAmount": ""})
        assert fields(view)["from"]["error"] and fields(view)["to"]["error"]
        p.act(session, ids["from"], value="usdt-trc20")
        view = p.act(session, ids["to"], value="monobank-uah")
        assert said(view)["Best Rate"] == "1 USDT ≈ 46.60 UAH" and "country" not in fields(view)
        view = p.act(session, ids["fromAmount"], value="1000")
        assert fields(view)["toAmount"]["value"] == "46 600" and "value" not in fields(view)["fromAmount"]
        view = p.act(session, ids["toAmount"], value="466")
        assert fields(view)["fromAmount"]["value"] == "10"
        view = p.act(session, action(view, "Swap Currencies"))
        assert fields(view)["from"]["value"] == "monobank-uah" and fields(view)["fromAmount"]["value"] == "466"

        p.act(session, ids["from"], value="usdt-trc20")
        view = p.act(session, ids["to"], value="cash-uah")
        assert fields(view)["country"]["value"] == "1" and fields(view)["city"]["value"] == "kyiv"
        p.act(session, action(view, "Swap Currencies"), error="opposite direction")
        view = p.act(session, fields(view)["country"]["actionId"], value="5")
        assert fields(view)["city"]["value"] == "warsaw"
        typed = {"from": "usdt-trc20", "to": "cash-uah", "fromAmount": "50", "toAmount": "", "country": "5", "city": "warsaw"}
        view = p.act(session, action(view, "Check Rates"), **typed)
        assert titles(view) == ["Alpha"] and seen[-1][3] == "city_url=warsaw"
        view = p.act(session, view["root"]["props"]["backActionId"])
        assert fields(view)["city"]["value"] == "warsaw" and fields(view)["fromAmount"]["value"] == "50"


if __name__ == "__main__":
    run(globals())
