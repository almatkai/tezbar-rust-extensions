"""Protocol tests for the data-03 lane. Run through tools/remote.py.

Services are local servers and rclone is a stand-in from these tests, so no real vault, remote,
file, clipboard or browser is ever used.
"""
import base64
import json
import os
from pathlib import Path
import re
import sys
import time
from urllib.parse import unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
import harness  # noqa: E402
from harness import MAC, FakeTools, Port, action, items, run, titles, web  # noqa: E402

BINS = sys.argv[1]
YES, NO = {"response": 1}, {"response": 0}
OPEN, COPY, ASK = "host.shell.open", "host.clipboard.write", "host.dialog.confirm"
SETTINGS, LAUNCH = "host.settings.open", "host.window.launchCommand"
JUNK = [(500, "x"), (404, {}), (429, ""), (200, "<html>"), (200, "[" * 5000), (302, "", {"Location": "https://elsewhere.example/"})]


def port_of(slug, data, origin, *, tools=None, answers=None):
    """`answers` are the answers to the questions in turn; the default is yes."""
    none = data / "no-tools"
    none.mkdir(exist_ok=True)
    ask = (lambda _: answers.pop(0)) if answers is not None else YES
    env = {"TEZBAR_PORT_FIXTURE_TOOLS": str(none), **(tools.env if tools else {})}
    return Port(BINS, LANE, slug, data / "app", {OPEN: True, COPY: True, ASK: ask, SETTINGS: True, LAUNCH: True}, origin=origin, env=env)


def calls(port, method):
    return [params for name, params in port.calls if name == method]


def copied(port):
    return [c["text"] for c in calls(port, COPY)]


def opened(port):
    return [c["target"] for c in calls(port, OPEN)]


def shown(view):
    return json.dumps(view, ensure_ascii=False)


def said(reply):
    return " ".join(f"{e.get('title') or ''} {e.get('message') or ''}" for e in reply.get("effects") or [])


def names(view):
    return [a["title"] for a in view["actions"]]


def item(view, title, kind="List.Item"):
    return next(props for props in items(view, kind) if props["title"] == title)


def labelled(view, label):
    """The first row whose second text is `label`."""
    return next(props for props in items(view) if props["subtitle"] == label)


def do(port, session, view, title, row=None, /, *, error=None, **values):
    return port.act(session, action(view, title, row), error=error, **values)


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def fields(view):
    return {n["props"]["id"]: n["props"] for n in view["root"]["children"] if "id" in n["props"]}


def metadata(view):
    return [(n["props"]["title"], n["props"]["text"]) for n in harness.nodes(view["root"]) if n["type"] == "Detail.Metadata.Label"]


def nothing(view):
    kind = view["root"]["type"]
    return next(n["props"] for n in view["root"]["children"] if n["type"] == f"{kind}.EmptyView")


def never(*_):
    raise AssertionError("No request was expected")


def recovers(port, command, failures, *, arguments=None, preferences=None):
    """Opens the command while the service fails, refreshes through every failure and then gets the real view."""
    session, view = port.open(command, arguments=arguments, preferences=preferences)
    while failures:
        empty = nothing(view)
        assert empty["title"] and empty["description"] and view["root"]["props"]["__hasServerSearch"], view
        assert "elsewhere" not in shown(view) and "<html" not in shown(view)
        failures.pop(0)
        view = do(port, session, view, "Refresh")
    return session, view


def files_hide(folder, *private):
    for file in Path(folder).rglob("*"):
        if file.is_file():
            content = file.read_bytes()
            for secret in private:
                assert secret.encode() not in content, f"{secret} is readable in {file.name}"


# ---- cuid2-generator ----

def test_cuid2(folder):
    with port_of("cuid2-generator", folder, None) as port:
        _, reply = port.open("generate")
        assert reply["mode"] == "no-view" and re.fullmatch(r"[a-z][0-9a-z]{23}", copied(port)[0])
        assert copied(port)[0] in reply["message"]
        port.open("generate", arguments={"numberOfIdsToGenerate": " 500 "})
        ids = copied(port)[1].split("\r\n")
        assert len(set(ids)) == 500 and all(re.fullmatch(r"[a-z][0-9a-z]{23}", one) for one in ids)
        for bad, reason in [("0", "from 1 to 500"), ("-3", "not a number"), ("много", "not a number"), ("501", "more than the 500"), ("9" * 400, "more than")]:
            port.open("generate", arguments={"numberOfIdsToGenerate": bad}, error=reason)
        assert len(copied(port)) == 2


# ---- 5devs ----

STREET = {"cep": "01001-000", "logradouro": "Praça da Sé", "complemento": "lado ímpar", "bairro": "Sé", "localidade": "São Paulo", "uf": "SP"}


def digits(text):
    return [int(c) for c in text if c.isdigit()]


def valid_cpf(text):
    d = digits(text)
    check = lambda n: (sum(x * (n + 1 - i) for i, x in enumerate(d[:n])) * 10) % 11 % 10  # noqa: E731
    return len(d) == 11 and (check(9), check(10)) == (d[9], d[10])


def valid_cnpj(text):
    d = digits(text)
    weights = [6, 5, 4, 3, 2, 9, 8, 7, 6, 5, 4, 3, 2]
    check = lambda n: (lambda rest: 0 if rest < 2 else 11 - rest)(sum(x * w for x, w in zip(d[:n], weights[13 - n:])) % 11)  # noqa: E731
    return len(d) == 14 and (check(12), check(13)) == (d[12], d[13])


def valid_luhn(text):
    return sum(x if i % 2 == 0 else (2 * x - 9 if x > 4 else 2 * x) for i, x in enumerate(reversed(digits(text)))) % 10 == 0


def test_people_and_companies(folder):
    with web(lambda *_: (200, [STREET])) as (origin, seen), port_of("5devs", folder, origin) as port:
        session, view = port.open("pessoa")
        cpf = labelled(view, "CPF")["title"]
        assert cpf.isdigit() and valid_cpf(cpf) and labelled(view, "CEP")["title"] == "01001000"
        assert re.fullmatch(r"\d{8}[\dX]", labelled(view, "RG")["title"]) and re.fullmatch(r"[1-9]{2}9\d{8}", labelled(view, "Phone")["title"])
        do(port, session, view, "Copy", labelled(view, "CPF"))
        assert copied(port) == [cpf]
        assert next(a for a in view["actions"] if a["title"] == "Toggle Mask")["shortcut"]["key"] == "m"
        view = do(port, session, view, "Toggle Mask")
        masked = labelled(view, "CPF")["title"]
        assert re.fullmatch(r"\d{3}\.\d{3}\.\d{3}-\d\d", masked) and "".join(map(str, digits(masked))) == cpf
        do(port, session, view, "Copy", labelled(view, "CPF"))
        assert copied(port)[-1] == masked and len(seen) == 1
        view = port.search(session, "01001000")
        assert titles(view) == ["01001-000"]
        view = port.search(session, "🙂")
        assert nothing(view)["title"] == "No Results"
        view = do(port, session, port.search(session, ""), "Generate New Person")
        assert labelled(view, "CPF")["title"] != masked and len(seen) == 2
        # The mask is remembered, also for the other commands.
        _, view = port.open("empresa")
        cnpj = labelled(view, "CNPJ")["title"]
        assert re.fullmatch(r"\d\d\.\d{3}\.\d{3}/0001-\d\d", cnpj) and valid_cnpj(cnpj)
        assert all(labelled(view, label)["title"] for label in ["Name", "State Registration", "Opening Date", "Site", "Email", "Street", "Phone"])
        path = unquote(seen[0][2])
        assert seen[0][1] == "viacep.com.br" and re.fullmatch(r"/ws/[A-Z]{2}/[^/]+/[A-Za-z]+/json/", path), path


def test_address_recovers(folder):
    failures = [*JUNK[:5], (200, {"erro": True}), (200, [{"cep": None}, 5, "x"])]
    with web(lambda *_: failures[0] if failures else (200, [{**STREET, "complemento": "", "bairro": "<b>Sé\u202e\n" + "я" * 5000}])) as (origin, _), \
            port_of("5devs", folder, origin) as port:
        session, view = port.open("endereco")
        while failures:
            problem = item(view, "Address unavailable")
            assert problem["subtitle"], problem
            failures.pop(0)
            view = do(port, session, view, "Try Again", problem)
        district = labelled(view, "Neighborhood")["title"]
        assert "\u202e" not in district and "\n" not in district and len(district.encode()) <= 1000
        assert "Complement" not in shown(view) and 100 <= int(labelled(view, "Number")["title"]) <= 999
        do(port, session, view, "Generate New Address")


def test_address_failure_keeps_the_person(folder):
    with web(lambda *_: (503, "")) as (origin, _), port_of("5devs", folder, origin) as port:
        _, view = port.open("pessoa")
        assert valid_cpf(labelled(view, "CPF")["title"]) and item(view, "Address unavailable") and labelled(view, "Phone")


def test_vehicles_cards_and_utilities(folder):
    towns = [(200, [{"nome": "Município Novo"}]), (500, ""), (200, "x")]
    with web(lambda *_: towns.pop(0)) as (origin, seen), port_of("5devs", folder, origin) as port:
        session, view = port.open("veiculo")
        assert re.fullmatch(r"[A-Z]{3}\d[A-Z]\d\d", labelled(view, "License Plate")["title"]) and len(labelled(view, "Renavam")["title"]) == 11
        assert labelled(view, "City")["title"] == "Município Novo" and labelled(view, "State")["title"] in seen[0][2]
        for _ in range(2):
            view = do(port, session, view, "Generate New Vehicle")
            assert "Capital" in labelled(view, "City")["accessories"][0]["text"] and labelled(view, "City")["title"]
        session, view = port.open("cartao")
        number = labelled(view, "Number")["title"]
        assert len(number) == 16 and valid_luhn(number) and labelled(view, "Brand")["title"] == ("Visa" if number[0] == "4" else "MasterCard")
        assert "test data" in items(view, "List.Section")[0]["title"]
        view = do(port, session, view, "Generate New Card")
        assert labelled(view, "Number")["title"] != number
        session, view = port.open("uteis")
        assert "Toggle Mask" not in names(view) and re.fullmatch(r"[0-9a-f]{8}-[0-9a-f]{4}-1[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}", labelled(view, "UUID v1")["title"])
        old = labelled(view, "UUID v4")["title"]
        assert labelled(do(port, session, view, "Generate New Utils"), "UUID v4")["title"] != old
        assert len(seen) == 3


# ---- cardpointers ----

CARD = {
    "slug": "sapphire", "title": "Sapphire <Preferred> 🙂", "bonus": "75,000", "months": 3, "spend": "5,000", "currency": "Points", "applicationNotes": "Не чаще раза в 48 месяцев",
    "earnings": [{"name": "Dining", "icon": "restaurant_menu", "points": 3}, {"name": "Other", "icon": "?", "points": "1"}], "features": [{"name": "Trip insurance"}],
    "fee": 95, "foreignFees": False, "bankName": "Chase", "network": "Visa", "phone": "1-800-432-3117", "reconsideration": "(888) 270-2127", "card_id": 7,
}
OFFER = {
    "slug": "ikea-1", "title": "IKEA", "subtitle": None, "total_available": "250", "value": 25.5, "is_minimum_required": True, "bank_name": "Amex", "end": "2026-12-31T00:00", "url": "https://ikea.com/",
    "terms": "Line <one>\nLine two", "related": [{"slug": "ikea-2", "title": "IKEA 2"}], "cards": [{"slug": "sapphire", "name": "Sapphire"}, {"slug": "../evil", "name": "Evil"}],
}


def points(method, host, path, query, headers, body):
    assert (method, host, query) == ("GET", "api.cardpointers.com", "")
    return 200, {
        "/api/raycast/cards": {"cards": [CARD, {"slug": "../x", "title": "bad"}, 5]},
        "/api/raycast/offers": {"offers": [OFFER, {"slug": "old", "title": "Old", "expired": True}]},
        "/api/raycast/cards/sapphire": {"cards": [CARD]},
        "/api/raycast/offers/ikea-1": {"offers": [OFFER]},
        "/api/raycast/offers/ikea-2": {"success": False, "offers": []},
    }.get(path, {"results": [CARD] if "sap" in path else [OFFER] if "ikea" in path else []})


def test_cards(folder):
    with web(points) as (origin, seen), port_of("cardpointers", folder, origin) as port:
        session, view = port.open("search-cards", arguments={"cardName": " sap/ф?#.. "})
        assert unquote(seen[0][2]) == "/api/raycast/search/cards/sap/ф?#.." and seen[0][2].count("/") == 5
        tile = item(view, CARD["title"], "Grid.Item")
        assert tile["content"]["source"].endswith("/images/cards/sapphire.png") and ("Open in CardPointers" in names(view)) == MAC
        view = do(port, session, view, "View Details", tile)
        assert item(view, CARD["title"])["accessories"][0]["text"] == "Bonus: 75,000"
        assert item(view, "Dining")["accessories"][0]["text"] == "3×" and item(view, "Annual Fee")["subtitle"] == "$95"
        do(port, session, view, "Copy All Earnings", item(view, "Dining"))
        assert copied(port) == ["Dining\nOther\n"]
        do(port, session, view, "Apply in Browser")
        do(port, session, view, "Call", item(view, "Reconsideration"))
        assert opened(port) == ["https://link.cardpointers.com/rc/sapphire", "tel:8882702127"]
        view = port.search(session, "insurance")
        assert titles(view) == ["Trip insurance"]
        view = back(port, session, view)
        assert len(items(view, "Grid.Item")) == 1 and len(seen) == 2
        session, view = port.open("top-cards")
        assert titles(view, "Grid.Item") == [CARD["title"]]
        assert nothing(port.search(session, "🙃" * 500))["title"] == "No Results"


def test_offers(folder):
    with web(points) as (origin, _), port_of("cardpointers", folder, origin) as port:
        session, view = port.open("top-offers")
        # The web site has no pages for offers.
        assert item(view, "Old", "Grid.Item")["subtitle"] == "Expired" and "Open in Browser" not in names(view)
        view = do(port, session, view, "View Details", item(view, "IKEA", "Grid.Item"))
        assert item(view, "Optimal Spend")["subtitle"] == "$250" and item(view, "Value")["subtitle"] == "$25.50" and item(view, "Expires")["subtitle"] == "2026-12-31"
        assert item(view, "Deal Type")["subtitle"] == "Amex Offer" and "Evil" not in shown(view)
        terms = do(port, session, view, "Read Terms")
        assert "Line \\<one\\>" in terms["root"]["props"]["markdown"]
        view = back(port, session, terms)
        gone = do(port, session, view, "View Offer", item(view, "IKEA 2"))
        assert nothing(gone)["title"] == "Not Found"
        view = back(port, session, gone)
        view = do(port, session, view, "View Card", item(view, "Sapphire"))
        assert item(view, "Rewards")["subtitle"] == "Points"
        _, view = port.open("search-offers", arguments={"offerName": "ничего"})
        assert nothing(view)["title"] == "No Offers Found"
        _, view = port.open("search-offers", arguments={"offerName": "ikea"})
        assert titles(view, "Grid.Item") == ["IKEA"]


def test_cards_recover(folder):
    failures = list(JUNK)
    with web(lambda *call: failures[0] if failures else points(*call)) as (origin, _), port_of("cardpointers", folder, origin) as port:
        _, view = recovers(port, "top-cards", failures)
        assert titles(view, "Grid.Item") == [CARD["title"]]


# ---- keeper-security ----

KEY, PASSWORD, NOTE, PIN = "schlüssellos-KEY-1", "p4ss`w\"ö🙂", "geheime Notiz", "4711-PIN"
VAULT = [
    {"record_uid": "AbC-1_x", "title": "Почта <b>", "type": "login", "description": "me @ mail"},
    {"record_uid": "Card1", "title": " ", "type": "bankCard", "description": None},
    {"record_uid": "x; rm", "title": "Odd", "type": "newKind"}, 5,
]
RECORD = {
    "title": "Почта", "type": "login", "client_modified_time": "2026-01-02T03:04:05.000Z", "shared": True, "notes": NOTE,
    "fields": [{"type": "login", "value": ["me@mail.example"]}, {"type": "password", "value": [PASSWORD]}, {"type": "oneTimeCode", "value": ["otpauth://totp/x?secret=SEEDSEED"]}],
    "custom": [{"type": "pinCode", "label": "PIN", "value": [PIN]}, {"type": "text", "label": "Город", "value": ["Алматы"]}],
}


class Keeper:
    def __init__(self):
        self.fail, self.commands, self.changes = [], [], {}

    def __call__(self, method, host, path, query, headers, body):
        headers = {name.lower(): value for name, value in headers.items()}
        assert (method, host, path, query) == ("POST", "localhost", "/api/v1/executecommand", ""), (method, host, path)
        assert headers["api-key"] == "KEY-1"
        command = json.loads(body)["command"]
        self.commands.append(command)
        if self.fail:
            return self.fail[0]
        message, data = "", None
        if command in self.changes:
            return self.changes[command]
        if command == "list --format=json":
            data = VAULT
        elif command == "server":
            message = "keepersecurity.eu"
        elif command.startswith("get "):
            data = RECORD
        elif command.startswith("totp "):
            message = "Previous 111111\nCurrent   246810   valid for 9 sec\nNext 222222"
        elif command.startswith("share create "):
            message = "https://keepersecurity.eu/vault/share#SHAREKEY"
        return 200, {"status": "success", "command": command, "message": message, "data": data}


def test_vault(folder):
    keeper, answers = Keeper(), [NO, YES]
    with web(keeper) as (origin, _), port_of("keeper-security", folder, origin, answers=answers) as port:
        session, view = port.open("my-vault", preferences={"apiKey": " KEY-1 "})
        assert titles(view) == ["Почта <b>", "Card1", "Odd"] and keeper.commands == ["list --format=json", "server"]
        assert item(view, "Card1")["accessories"][0]["text"] == "Bank Card"
        mail = item(view, "Почта <b>")
        do(port, session, view, "Open in Browser", mail)
        assert opened(port) == ["https://keepersecurity.eu/vault/#detail/AbC-1_x"]
        # A record whose id could change the command offers nothing that would use it.
        offered = [a["title"] for a in view["actions"] if a["id"] in item(view, "Odd")["actionIds"]]
        assert offered == ["Sync Records"]
        assert "Copy Password" not in [a["title"] for a in view["actions"] if a["id"] in item(view, "Card1")["actionIds"]]
        view = do(port, session, view, "Copy Login", mail)
        view = do(port, session, view, "Copy Password", item(view, "Почта <b>"))
        view = do(port, session, view, "Copy Two Factor Code", item(view, "Почта <b>"))
        assert copied(port) == ["me@mail.example", PASSWORD, "246810"] and "246810" not in shown(view)
        before = len(keeper.commands)
        assert do(port, session, view, "One-Time Share Record", item(view, "Почта <b>"))["mode"] == "unchanged"
        assert len(keeper.commands) == before
        view = do(port, session, view, "One-Time Share Record", item(view, "Почта <b>"))
        assert keeper.commands[-1] == "share create AbC-1_x -e 7d" and copied(port)[-1].endswith("#SHAREKEY") and "SHAREKEY" not in shown(view)
        question = calls(port, ASK)[0]
        assert "7 days" in question["message"] and "Почта" in question["message"]
        # The chosen type is remembered.
        menu = items(view, "List.Dropdown")[0]
        view = port.act(session, menu["actionId"], value="bankCard")
        assert titles(view) == ["Card1"]
        session, view = port.open("my-vault", preferences={"apiKey": "KEY-1"})
        assert titles(view) == ["Card1"]
        view = port.act(session, items(view, "List.Dropdown")[0]["actionId"], value="null")
        assert titles(port.search(session, "ПОЧТА"))== ["Почта <b>"]
        view = do(port, session, port.search(session, ""), "Sync Records")
        assert "synced" in said(view) and keeper.commands[-2:] == ["sync-down", "list --format=json"]
    files_hide(folder, "KEY-1", PASSWORD, "246810", "SHAREKEY", "me@mail", "Почта")


def test_record_details_hide_secrets(folder):
    with web(Keeper()) as (origin, _), port_of("keeper-security", folder, origin) as port:
        session, view = port.open("my-vault", preferences={"apiKey": "KEY-1"})
        view = do(port, session, view, "Show Details", item(view, "Почта <b>"))
        for secret in [PASSWORD, NOTE, PIN, "otpauth", "SEEDSEED", "KEY-1"]:
            assert secret not in shown(view), secret
        assert item(view, "Город")["subtitle"] == "Алматы" and item(view, "Shared")["subtitle"] == "Yes" and item(view, "Login")["subtitle"] == "me@mail.example"
        assert port.search(session, PIN)["root"]["children"][0]["type"] == "List.EmptyView"
        view = port.search(session, "")
        do(port, session, view, "Copy Value", item(view, "PIN"))
        assert copied(port) == [PIN]
        page = do(port, session, view, "Show Value", item(view, "Password"))
        assert PASSWORD in page["root"]["props"]["markdown"]
        assert PASSWORD not in shown(back(port, session, page))
    files_hide(folder, PASSWORD, NOTE, PIN, "SEEDSEED")


def test_vault_recovers(folder):
    keeper = Keeper()
    keeper.fail = [(401, {"error": "KEY-1"}), (403, ""), *JUNK, (200, {"status": "error", "message": PASSWORD}), (200, {"status": "success", "data": "?"})]
    with web(keeper) as (origin, _), port_of("keeper-security", folder, origin) as port:
        session, view = recovers(port, "my-vault", keeper.fail, preferences={"apiKey": "KEY-1"})
        assert titles(view)[0] == "Почта <b>"
        keeper.changes = {"totp AbC-1_x --range 1": (500, {"message": "Record does not contain TOTP codes"}), "get AbC-1_x --format=json": (500, {"error": PASSWORD})}
        view = do(port, session, view, "Copy Two Factor Code", item(view, "Почта <b>"), error="No Two-Factor Code")
        view = do(port, session, view, "Copy Password", item(view, "Почта <b>"), error="Keeper Has a Problem")
        assert PASSWORD not in shown(view) and copied(port) == []
        keeper.changes = {"list --format=json": (200, {"status": "success", "data": {"message": "No records found"}})}
        _, view = port.open("my-vault", preferences={"apiKey": "KEY-1"})
        assert nothing(view)["title"] == "No Records Found"


def test_keeper_settings_are_checked_first(folder):
    with web(never) as (origin, seen), port_of("keeper-security", folder, origin) as port:
        for settings in [{}, {"apiKey": "k", "apiUrl": "http://192.168.0.7:9092"}, {"apiKey": "k", "apiUrl": "https://me:pw@vault.example"}, {"apiKey": "k", "apiUrl": "ключ"}, {"apiKey": "k\u00e9y"}]:
            session, view = port.open("my-vault", preferences=settings)
            assert nothing(view)["title"] == "Check the Keeper Settings" and "me:pw" not in shown(view)
            do(port, session, view, "Open Settings")
        assert len(calls(port, SETTINGS)) == 5 and not seen


def test_generators(folder):
    symbols = "!@#$%()+;<>=?[]{}^.,"
    with web(never) as (origin, seen), port_of("keeper-security", folder, origin) as port:
        session, view = port.open("generate-password-quick")
        made = copied(port)[0]
        assert len(made) == 20 and any(c in symbols for c in made) and any(c.isdigit() for c in made) and made not in shown(view)
        assert port.refresh(session)["mode"] == "unchanged" and len(copied(port)) == 1
        do(port, session, view, "Copy Again")
        page = do(port, session, view, "Show Password")
        assert copied(port) == [made, made] and made in page["root"]["props"]["markdown"]
        view = do(port, session, back(port, session, page), "Generate New")
        assert copied(port)[2] != made and len(copied(port)) == 3

        session, view = port.open("generate-password")
        assert fields(view)["length"]["defaultValue"] == "20" and len(copied(port)) == 3
        form = {"length": "33", "includeSymbols": False, "includeDigits": True, "includeUppercase": False, "includeLowercase": False}
        for bad in ["", "19", "100", "20.5", "много", "+30"]:
            view = do(port, session, view, "Generate Password", error="Check the Length", **{**form, "length": bad})
        view = do(port, session, view, "Generate Password", error="Nothing to Choose From", **{**form, "includeDigits": False})
        assert fields(view)["includeDigits"]["defaultValue"] is False and len(copied(port)) == 3
        do(port, session, view, "Generate Password", **form)
        assert re.fullmatch(r"\d{33}", copied(port)[3])

        _, view = port.open("generate-passphrase")
        words = copied(port)[4].split(" ")
        assert len(words) == 24 and all(re.fullmatch(r"[a-z]{3,8}", word) for word in words) and copied(port)[4] not in shown(view)
        assert not seen
    files_hide(folder, *copied(port))


# ---- rclone-raycast ----

DAEMON = """
import os, pathlib
place = pathlib.Path(__file__).parent.parent
(place / "auth.json").write_text(json.dumps([os.environ.get("RCLONE_RC_USER"), os.environ.get("RCLONE_RC_PASS"), os.environ.get("RCLONE_RC_NO_AUTH"), os.getpid()]))
print("2026/01/01 00:00:00 NOTICE: Hello", file=sys.stderr, flush=True)
print("2026/01/01 00:00:00 NOTICE: Serving remote control on http://127.0.0.1:53211/", file=sys.stderr, flush=True)
sys.stdin.read()
(place / "ended").write_text("x")
"""
PROVIDERS = [
    {"Name": "s3", "Description": "Amazon S3", "Options": [
        {"Name": "provider", "Examples": [{"Value": "AWS", "Help": "Amazon Web Services"}, {"Value": "Minio", "Help": "Minio"}]},
        {"Name": "access_key_id", "Sensitive": True}, {"Name": "region", "Provider": "AWS", "Help": "Region to connect to.\nMore", "Examples": [{"Value": "eu-west-1"}]},
        {"Name": "endpoint", "Provider": "!AWS", "Required": True}, {"Name": "chunk_size", "Type": "SizeSuffix", "DefaultStr": "5Mi", "Advanced": True}]},
    {"Name": "drive", "Description": "Google Drive", "Options": [{"Name": "client_id"}, {"Name": "token", "Advanced": True}]},
    {"Name": "sftp", "Description": "SSH/SFTP", "Options": [
        {"Name": "host", "Required": True}, {"Name": "user", "DefaultStr": "me"}, {"Name": "pass", "IsPassword": True}, {"Name": "use_agent", "Type": "bool", "DefaultStr": "false"}]},
]
INFO = {
    "main": [{"Name": "transfers", "FieldName": "Transfers", "Groups": "Performance", "Type": "int", "Default": 4, "DefaultStr": "4"},
             {"Name": "track_renames", "FieldName": "TrackRenames", "Groups": "Sync", "Type": "bool", "Default": False, "DefaultStr": "false"}],
    # The names are listed like this, but are called ExcludeRule and MetaRules: {ExcludeRule} in the values and parameters.
    "filter": [{"Name": "exclude", "FieldName": "RulesOpt.ExcludeRule", "Groups": "Filter", "Type": "stringArray", "Default": [], "DefaultStr": "[]"},
               {"Name": "metadata_exclude", "FieldName": "MetaRules.ExcludeRule", "Groups": "Filter,Metadata", "Type": "stringArray", "Default": [], "DefaultStr": "[]"},
               {"Name": "not_in_values", "FieldName": "Elsewhere.Rule", "Groups": "Filter", "Type": "stringArray", "Default": [], "DefaultStr": "[]"}],
    "mount": [{"Name": "allow_other", "FieldName": "AllowOther", "Type": "bool", "DefaultStr": "false"}, {"Name": "daemon", "FieldName": "Daemon", "Type": "bool"}],
    "vfs": [{"Name": "vfs_cache_mode", "FieldName": "CacheMode", "Type": "CacheMode", "DefaultStr": "off"}],
}
VALUES = {
    "main": {"Transfers": 8, "TrackRenames": False}, "filter": {"ExcludeRule": [], "MetaRules": {"ExcludeRule": []}},
    "mount": {"AllowOther": False, "Daemon": False}, "vfs": {"CacheMode": "off"},
}


class Rclone:
    """Answers as the remote control does. `yours` says whether the user runs a daemon too."""

    def __init__(self, folder, yours=False):
        self.folder, self.yours, self.fail, self.log, self.jobs = folder, yours, {}, [], []
        self.config = {
            "Диск": {"type": "drive", "client_id": "123", "token": '{"access_token":"TOKENTOKEN"}'},
            "box": {"type": "sftp", "host": "box.example", "user": "me", "pass": "OBSCURED"},
            "web": {"type": "http", "url": "https://u:HTTPPASS@files.example/"},
        }
        self.mounts = [{"Fs": "box:/a", "MountPoint": "/mnt/a", "MountedOn": "2026-01-01T10:00:00Z"}, {"Fs": "boxes:", "MountPoint": "/mnt/b"}]
        self.job = {"finished": False}

    def calls(self, path):
        return [body for name, body in self.log if name == path]

    def __call__(self, method, host, path, query, headers, body):
        assert (method, host, query) == ("POST", "127.0.0.1", ""), (method, host, path)
        given = {name.lower(): value for name, value in headers.items()}.get("authorization")
        if given is None and not self.yours:
            return 401, {"error": "Unauthorized"}
        if given is not None:
            user, password, *_ = json.loads((self.folder / "auth.json").read_text())
            assert given == "Basic " + base64.b64encode(f"{user}:{password}".encode()).decode() and len(password) == 48
        path, body = path[1:], json.loads(body)
        self.log.append((path, body))
        if path in self.fail:
            return self.fail[path]
        if path == "config/create":
            self.config[body["name"]] = {"type": body["type"], **body["parameters"]}
        if path == "config/delete":
            del self.config[body["name"]]
        if path == "core/quit":
            self.yours = False
        if body.get("_async"):
            self.jobs.append((path, body))
            return 200, {"jobid": 7}
        return 200, {
            "core/pid": {"pid": 4242}, "config/listremotes": {"remotes": list(self.config)}, "config/dump": self.config, "config/get": self.config.get(body.get("name"), {}),
            "config/providers": {"providers": PROVIDERS}, "mount/listmounts": {"mountPoints": self.mounts}, "options/info": INFO, "options/get": VALUES,
            "job/status": self.job, "core/stats": {"bytes": 1536, "totalBytes": 3072, "speed": 512, "transfers": 1, "totalTransfers": 2, "deletes": 3, "eta": 61, "transferring": [{"name": "папка/файл 🙂"}]},
        }.get(path, {})


def rclone_tools(folder):
    tools = FakeTools(folder, rclone=DAEMON)
    if not MAC:
        (tools.folder / "rclone.cmd").write_text(f'@"{sys.executable}" -IB "%~dp0rclone" %*\n', encoding="utf-8")
    return tools


def open_with(port, command, **context):
    return "context", port.request("session.open", sessionId="context", commandName=command, argumentValues={}, preferences={}, launchContext=context)


def gone(pid):
    try:
        os.kill(pid, 0)
    except OSError:
        return True
    return False


def test_private_rclone_lives_as_long_as_the_command(folder):
    rclone, tools = Rclone(folder), rclone_tools(folder)
    with web(rclone) as (origin, _), port_of("rclone-raycast", folder, origin, tools=tools) as port:
        port.env["RCLONE_RC_NO_AUTH"] = "true"
        session, view = port.open("list-remotes")
        assert titles(view) == ["Диск", "box", "web"] and item(view, "box")["accessories"][0]["text"] == "sftp"
        assert "TOKENTOKEN" not in shown(view) and "OBSCURED" not in shown(view)
        do(port, session, view, "Refresh Remotes")
        assert len(tools.calls("rclone")) == 1
        user, password, no_auth, pid = json.loads((folder / "auth.json").read_text())
        assert no_auth is None and password not in str(tools.calls()) and user not in str(tools.calls()) and password not in shown(view)
        assert not (folder / "ended").exists()
        port.dispose(session)
        end = time.monotonic() + 15
        while not ((folder / "ended").exists() or (MAC and gone(pid))):
            assert time.monotonic() < end, "rclone goes on after the command was closed"
            time.sleep(0.05)
        assert rclone.calls("core/quit") == [{}]
    files_hide(folder / "app", "TOKENTOKEN", "OBSCURED", password)


def test_rclone_missing_or_silent(folder):
    with web(Rclone(folder)) as (origin, _), port_of("rclone-raycast", folder, origin) as port:
        for command in ["list-remotes", "create-remote"]:
            _, view = port.open(command)
            assert nothing(view)["title"] == "rclone Not Found" and "rclone.org" in nothing(view)["description"]
    broken = FakeTools(folder, rclone="sys.exit(1)")
    if not MAC:
        (broken.folder / "rclone.cmd").write_text("@exit /b 1\n", encoding="utf-8")
    with web(Rclone(folder)) as (origin, _), port_of("rclone-raycast", folder, origin, tools=broken) as port:
        _, view = port.open("list-remotes")
        assert nothing(view)["title"] == "rclone Did Not Start"


def test_remotes(folder):
    rclone, answers = Rclone(folder, yours=True), [NO, YES, YES]
    with web(rclone) as (origin, _), port_of("rclone-raycast", folder, origin, answers=answers) as port:
        session, view = port.open("list-remotes")
        view = do(port, session, view, "View Remote", item(view, "web"))
        assert item(view, "url")["subtitle"] == "Set, not shown" and "HTTPPASS" not in shown(view)
        view = back(port, session, view)
        view = do(port, session, view, "View Remote", item(view, "box"))
        assert item(view, "host")["subtitle"] == "box.example" and item(view, "pass")["subtitle"] == "Set, not shown" and "OBSCURED" not in shown(view)
        assert "/mnt/a" in titles(view) and "/mnt/b" not in titles(view)
        do(port, session, view, "Run Operation", item(view, "Run Operation"))
        assert calls(port, LAUNCH) == [{"commandName": "run-operation", "launchContext": {"remote": "box"}}]
        view = do(port, session, view, "Unmount", item(view, "/mnt/a"))
        assert rclone.calls("mount/unmount") == [{"mountPoint": "/mnt/a"}]
        # Changing: only what is new is sent, and a password that is set is neither shown nor lost.
        form = do(port, session, view, "Edit Remote", item(view, "Edit Remote"))
        assert "OBSCURED" not in shown(form) and fields(form)["option-pass"]["defaultValue"] == "" and fields(form)["option-host"]["defaultValue"] == "box.example"
        same = {"option-host": "box.example", "option-user": "me", "option-pass": "", "option-use_agent": False}
        form = do(port, session, form, "Save Changes", **same)
        assert "No changes" in said(form) and not rclone.calls("config/update")
        rclone.fail["config/update"] = (500, {"error": "cannot use NEUES-PW at https://a:b@x.example/", "input": {"parameters": {"pass": "NEUES-PW"}}})
        changed = {**same, "option-pass": "NEUES-PW", "option-use_agent": True}
        form = do(port, session, form, "Save Changes", error="rclone Reported a Problem", **changed)
        assert "NEUES-PW" not in shown(form) and "a:b@" not in shown(form) and fields(form)["option-use_agent"]["defaultValue"] is True
        del rclone.fail["config/update"]
        view = do(port, session, form, "Save Changes", **changed)
        assert rclone.calls("config/update")[-1] == {"name": "box", "parameters": {"pass": "NEUES-PW", "use_agent": "true"}, "opt": {"obscure": True}}
        # Removing asks first.
        assert do(port, session, view, "Remove Remote", item(view, "Remove Remote"))["mode"] == "unchanged" and "box" in rclone.config
        view = do(port, session, view, "Remove Remote", item(view, "Remove Remote"))
        assert titles(view) == ["Диск", "web"] and "files stored there stay" in calls(port, ASK)[0]["message"]
        view = do(port, session, view, "Remove Remote", item(view, "Диск"))
        assert titles(view) == ["web"] and rclone.calls("config/delete") == [{"name": "box"}, {"name": "Диск"}]


def test_sign_in_of_a_changed_remote_is_kept(folder):
    rclone = Rclone(folder, yours=True)
    with web(rclone) as (origin, _), port_of("rclone-raycast", folder, origin) as port:
        session, view = port.open("list-remotes")
        view = do(port, session, view, "View Remote", item(view, "Диск"))
        view = do(port, session, view, "Edit Remote", item(view, "Edit Remote"))
        do(port, session, view, "Save Changes", **{"option-client_id": "456"})
        assert rclone.calls("config/update")[0]["parameters"] == {"client_id": "456", "config_refresh_token": "false"}


def test_create_remote(folder):
    rclone = Rclone(folder, yours=True)
    with web(rclone) as (origin, _), port_of("rclone-raycast", folder, origin) as port:
        session, view = port.open("create-remote")
        assert titles(view) == ["Google Drive", "Amazon S3", "SSH/SFTP"]
        view = do(port, session, view, "Select Backend", item(view, "Amazon S3"))
        view = do(port, session, view, "Select Provider", item(view, "Amazon Web Services"))
        assert list(fields(view)) == ["name", "option-access_key_id", "option-region"]
        typed = {"name": "новый", "option-access_key_id": "AKIAGEHEIM", "option-region": "eu-west-1"}
        view = do(port, session, view, "Show Advanced Options", **typed)
        assert fields(view)["option-chunk_size"]["defaultValue"] == "5Mi" and fields(view)["name"]["defaultValue"] == "новый" and "AKIAGEHEIM" not in shown(view)
        full = {**typed, "option-chunk_size": "5Mi"}
        for name in ["", "a:b", "-x", "a/b"]:
            view = do(port, session, view, "Create Remote", error="Check the Name", **{**full, "name": name})
        view = do(port, session, view, "Create Remote", error="Name Already Used", **{**full, "name": "box"})
        rclone.fail["config/create"] = (500, {"error": "bad key AKIAGEHEIM"})
        view = do(port, session, view, "Create Remote", error="Remote Not Finished", **full)
        assert "AKIAGEHEIM" not in shown(view)
        del rclone.fail["config/create"]
        view = do(port, session, view, "Create Remote", **full)
        assert rclone.calls("config/create")[-1] == {
            "name": "новый", "type": "s3", "opt": {"obscure": True}, "parameters": {"provider": "AWS", "access_key_id": "AKIAGEHEIM", "region": "eu-west-1"}}
        assert "новый Created" in view["root"]["props"]["markdown"]
        do(port, session, view, "Run Operation")
        assert calls(port, LAUNCH)[-1]["launchContext"] == {"remote": "новый"}
        session, view = port.open("create-remote")
        view = do(port, session, view, "Select Backend", item(view, "SSH/SFTP"))
        view = do(port, session, view, "Create Remote", error="Something Is Missing", name="x", **{"option-host": " "})
    files_hide(folder / "app", "AKIAGEHEIM")


def test_sync_asks_runs_once_and_reports(folder):
    rclone, tools, answers = Rclone(folder), rclone_tools(folder), [NO, YES]
    with web(rclone) as (origin, _), port_of("rclone-raycast", folder, origin, tools=tools, answers=answers) as port:
        session, view = open_with(port, "run-operation", remote="box")
        assert titles(view) == ["mount", "copy", "copyfile", "copyurl", "sync", "move", "movefile", "delete", "deletefile", "purge"]
        assert not rclone.log and titles(port.search(session, "mirror")) == ["sync"]
        view = port.search(session, "")
        view = do(port, session, view, "Open sync")
        assert fields(view)["source"]["defaultValue"] == "box:/" and "Closing this command ends" in shown(view)
        paths = {"source": "box:/фото", "destination": "Диск:/копия"}
        view = do(port, session, view, "Show Flags", **paths)
        shown_fields = fields(view)
        assert shown_fields["flag-main-Transfers"]["defaultValue"] == "8" and "flag-main-TrackRenames" in shown_fields and "flag-mount-AllowOther" not in shown_fields
        assert shown_fields["source"]["defaultValue"] == "box:/фото"
        form = {**paths, "flag-main-Transfers": "2", "flag-main-TrackRenames": False, "flag-filter-ExcludeRule": "*.{tmp,bak}, кэш/**", "flag-filter-MetaRules.ExcludeRule": "a=b"}
        assert not any("Elsewhere" in name or "RulesOpt" in name for name in shown_fields)
        view = do(port, session, view, "Run", error="Check the Flags", **{**form, "flag-main-Transfers": "x"})
        view = do(port, session, view, "Run", error="Check the Flags", **{**form, "flag-filter-ExcludeRule": "*.{tmp,bak"})
        view = do(port, session, view, "Run", error="Check the Paths", **{**form, "destination": "box:/фото/"})
        assert not calls(port, ASK)
        assert do(port, session, view, "Run", **form)["mode"] == "unchanged" and not rclone.jobs
        question = calls(port, ASK)[0]
        assert all(part in question["message"] for part in ["From: box:/фото", "To: Диск:/копия", "not in the source are DELETED", "transfers"]), question
        assert question["buttons"][1] == "Sync and Delete" and question["defaultId"] == 0
        view = do(port, session, view, "Run", **form)
        (path, body), = rclone.jobs
        group = body.pop("_group")
        rules = {"ExcludeRule": ["*.{tmp,bak}", "кэш/**"], "MetaRules": {"ExcludeRule": ["a=b"]}}
        assert path == "sync/sync" and body == {"srcFs": "box:/фото", "dstFs": "Диск:/копия", "_async": True, "_config": {"Transfers": 2}, "_filter": rules}
        assert "sync: Running" in view["title"] and ("Transferred", "1.5 KiB of 3.0 KiB") in metadata(view) and ("Deleted Files", "3") in metadata(view)
        view = port.refresh(session)
        assert ("Now", "папка/файл 🙂") in metadata(view) and rclone.calls("core/stats")[-1] == {"group": group}
        rclone.fail["job/status"] = (500, "")
        assert port.refresh(session)["mode"] == "unchanged"
        del rclone.fail["job/status"]
        rclone.job = {"finished": True, "success": False, "error": "directory not found ftp://a:PW@x/"}
        view = port.refresh(session)
        assert "Failed" in view["title"] and "directory not found" in view["root"]["props"]["markdown"] and "PW" not in shown(view)
        assert port.refresh(session)["mode"] == "unchanged" and len(rclone.jobs) == 1 and len(tools.calls()) == 1
        do(port, session, view, "Refresh")
        assert len(rclone.jobs) == 1


def test_every_operation_and_stop(folder):
    rclone = Rclone(folder, yours=True)
    wanted = [
        # Remotes have more than one letter here, because "b:" is a drive on Windows, for rclone too.
        ("copy", {"source": "one:x", "destination": "/tmp/y"}, "sync/copy", {"srcFs": "one:x", "dstFs": "/tmp/y"}, "Nothing is deleted"),
        ("copyfile", {"source": "one:x/f", "destination": "two:g"}, "operations/copyfile", {"srcFs": "one:x", "srcRemote": "f", "dstFs": "two:", "dstRemote": "g"}, "REPLACED"),
        ("copyurl", {"url": "https://files.example/a?sig=GEHEIM", "destination": "two:/d/g"}, "operations/copyurl", {"url": "https://files.example/a?sig=GEHEIM", "fs": "two:/d", "remote": "g"}, "files.example/a"),
        ("move", {"source": "one:x", "destination": "two:"}, "sync/move", {"srcFs": "one:x", "dstFs": "two:"}, "DELETED from the source"),
        ("movefile", {"source": "/tmp/f", "destination": "two:f"}, "operations/movefile", {"srcFs": "/tmp", "srcRemote": "f", "dstFs": "two:", "dstRemote": "f"}, "DELETED from the source"),
        ("delete", {"source": "one:/x"}, "operations/delete", {"fs": "one:/x"}, "ALL files"),
        ("deletefile", {"source": "one:/x/f"}, "operations/deletefile", {"fs": "one:/x", "remote": "f"}, "The file is DELETED"),
        ("purge", {"source": "one:/x/"}, "operations/purge", {"fs": "one:/", "remote": "x"}, "EVERYTHING"),
    ]
    with web(rclone) as (origin, _), port_of("rclone-raycast", folder, origin) as port:
        session, view = port.open("run-operation")
        for name, form, path, body, warning in wanted:
            view = do(port, session, view, f"Open {name}")
            assert "ends the operation" not in shown(view)
            view = do(port, session, view, "Run", **form)
            sent_path, sent = rclone.jobs[-1]
            assert sent_path == path and {k: v for k, v in sent.items() if k not in ("_async", "_group")} == body, (name, sent)
            assert warning in calls(port, ASK)[-1]["message"] and "GEHEIM" not in shown(calls(port, ASK)) and "GEHEIM" not in shown(view), name
            if name == "copy":
                rclone.job = {"finished": True, "success": False, "error": "context canceled"}
                view = do(port, session, view, "Stop")
                assert "Stopped" in view["title"] and rclone.calls("job/stop") == [{"jobid": 7}]
                rclone.job = {"finished": True, "success": True}
            else:
                assert "Finished" in view["title"], view["title"]
            view = back(port, session, back(port, session, view))
        assert len(rclone.jobs) == len(wanted)
        # A start that rclone refuses is said, without the address.
        view = do(port, session, view, "Open copyurl")
        rclone.fail["operations/copyurl"] = (500, {"error": "Get \"https://files.example/a?sig=GEHEIM\": refused"})
        view = do(port, session, view, "Run", error="rclone Reported a Problem", url="https://files.example/a?sig=GEHEIM", destination="two:/g")
        assert "refused" in said(view) and "GEHEIM" not in said(view)


def test_mount_needs_the_daemon_of_the_user(folder):
    rclone, tools = Rclone(folder), rclone_tools(folder)
    with web(rclone) as (origin, _), port_of("rclone-raycast", folder, origin, tools=tools) as port:
        session, view = port.open("run-operation")
        view = do(port, session, view, "Open mount")
        do(port, session, view, "Run", error="Start Your Own Daemon First", source="box:", mountpoint="/tmp/m")
        assert not calls(port, ASK) and not rclone.calls("mount/mount")
    rclone.yours = True
    with web(rclone) as (origin, _), port_of("rclone-raycast", folder, origin, tools=tools) as port:
        session, view = port.open("run-operation")
        view = do(port, session, view, "Show Flags" if "Show Flags" in names(view) else "Open mount")
        view = do(port, session, view, "Show Flags", source="box:", mountpoint="/tmp/m")
        assert "flag-mount-AllowOther" in fields(view) and "flag-mount-Daemon" not in fields(view)
        view = do(port, session, view, "Run", source="box:", mountpoint="/tmp/m", **{"flag-vfs-CacheMode": "full", "flag-mount-AllowOther": False})
        kind = {"mountType": "nfsmount"} if MAC else {}
        assert rclone.calls("mount/mount") == [{"fs": "box:", "mountPoint": "/tmp/m", "vfsOpt": {"CacheMode": "full"}, **kind}] and "Mounted" in said(view)
        assert len(tools.calls()) == 1


def test_daemon(folder):
    rclone, answers = Rclone(folder), [NO, YES]
    with web(rclone) as (origin, _), port_of("rclone-raycast", folder, origin, answers=answers) as port:
        session, view = port.open("start-daemon")
        assert "No rclone Daemon" in view["root"]["props"]["markdown"]
        do(port, session, view, "Copy Start Command")
        assert copied(port) == ["rclone rcd --rc-no-auth"]
        rclone.yours = True
        view = do(port, session, view, "Refresh")
        assert "4242" in view["root"]["props"]["markdown"]
        assert do(port, session, view, "Stop Daemon")["mode"] == "unchanged" and rclone.yours
        view = do(port, session, view, "Stop Daemon")
        assert not rclone.yours and "stopped" in said(view) and "No rclone Daemon" in view["root"]["props"]["markdown"]


def test_rclone_recovers(folder):
    rclone = Rclone(folder, yours=True)
    failures = [(500, {"error": "Failed to load config\n\u202efile"}), (500, "x"), (403, {"error": "authentication must be set up on the rc server"}), (200, "[1")]

    def routes(*call):
        rclone.fail = {"config/dump": failures[0]} if failures else {}
        return rclone(*call)

    with web(routes) as (origin, _), port_of("rclone-raycast", folder, origin) as port:
        _, view = recovers(port, "list-remotes", failures)
        assert "box" in titles(view)
        rclone.config = {}
        _, view = port.open("list-remotes")
        assert nothing(view)["title"] == "No Remotes Found" and "Create Remote" in names(view)


if __name__ == "__main__":
    run(globals())
