"""Protocol tests for the finance-01 lane. Run through tools/verify.py.

Every request goes to a local server and every link, copy, paste and question to this file, so
nothing here can reach a bank, a budget, a browser, the clipboard or a real shell profile. All
names, numbers and tokens are invented.
"""
from contextlib import contextmanager
from datetime import date, datetime, timedelta, timezone
import json
from pathlib import Path
import re
import sys
import time
from urllib.parse import parse_qsl, unquote, urlsplit

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import MAC, Port, action, items, nodes, run, titles, web, windows_only  # noqa: E402

BINS = sys.argv[1]
TRAY = {"host.tray.set": True, "host.tray.remove": True, "host.background.retain": {"retained": True},
        "host.background.release": {"retained": False}}
LAUNCH = {**TRAY, "host.window.launchCommand": True}


# --- helpers ----------------------------------------------------------------------------------

class Site:
    """Canned answers by "METHOD host/path". An answer is JSON data, a finished (status, body), or
    a function of (query, body, headers) that returns one of these."""

    def __init__(self, table):
        self.table, self.down, self.calls = table, None, []

    def __call__(self, method, host, path, query, headers, body):
        key = f"{method} {host}{unquote(path)}"
        query = dict(parse_qsl(query, keep_blank_values=True))
        headers = {name.lower(): value for name, value in headers.items()}
        try:
            sent = json.loads(body) if body else None
        except ValueError:
            sent = dict(parse_qsl(body.decode()))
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
def drive(data, slug, site, secrets=(), effects=None, env=None):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret may
    be in a view, a host call or a readable file."""
    say = {"response": 1}
    host = {"host.shell.open": True, "host.clipboard.write": True, "host.settings.open": True,
            "host.dialog.confirm": lambda _: dict(say), **(effects or {})}
    with web(site) as (origin, _), Port(BINS, LANE, slug, data, host, origin, env) as port:
        port.say, replies, inner, current = say, [], port.request, {}

        def request(method, **params):
            session, pressed = params.get("sessionId"), (params.get("payload") or {}).get("actionId")
            # The extension ignores buttons of a view that was replaced, so a test must not press them.
            assert not pressed or f'"{pressed}"' in current[session], "this view was already replaced"
            return keep(session, inner(method, **params))

        def keep(session, reply):
            replies.append(reply)
            if isinstance(reply, dict) and reply.get("root"):
                current[session] = json.dumps(reply)
            return reply

        def again(session, pressed, values):
            """The second message of a key that was hit twice."""
            return keep(session, inner("session.call", sessionId=session, operation="extension:invoke-action", payload={"actionId": pressed, "formValues": values}))
        port.request, port.again = request, again
        yield port
        shown = json.dumps([replies, port.calls], ensure_ascii=False)
        for secret in secrets:
            assert secret not in shown, f"{secret} was shown"
    for file in data.rglob("*"):
        if file.is_file():
            raw = file.read_bytes()
            for secret in secrets:
                assert secret.encode() not in raw, f"{secret} is readable in {file.name}"


def item(view, title, kind="List.Item"):
    found = [i for i in items(view, kind) if i["title"] == title]
    assert found, f"No row {title!r} in {titles(view, kind)}"
    return found[0]


def press(port, session, view, title, row=None, **values):
    return port.act(session, action(view, title, row and item(view, row)), **values)


def press_twice(port, session, view, title, row=None, **values):
    """A key that is hit twice sends the same button again. That may ask the user, tell and change
    nothing. Returns what is on screen in the end, with the notice of the first answer."""
    button = action(view, title, row and item(view, row))
    first = port.act(session, button, **values)
    questions = len(asked(port))
    second = port.again(session, button, values)
    assert not notice(second) and len(asked(port)) == questions, notice(second)
    assert json.dumps(first["root"]).count('"type"') == json.dumps(second["root"]).count('"type"'), "the same view"
    return {**second, "effects": first.get("effects")}


def notice(reply):
    """The notices of a view, or the message of a command without one."""
    return " ".join([effect.get("title") or "" for effect in reply.get("effects") or []] + [reply.get("message") or ""]).strip()


def extras(row):
    return [extra["text"] if "text" in extra else extra["tag"]["value"] for extra in row.get("accessories") or []]


def inside(view, row):
    """The node to look in: the whole Detail, or the list row called `row`."""
    return next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == row) if row else view["root"]


def facts(view, row=None):
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(inside(view, row)) if n["type"].endswith("Metadata.Label")}


def tags(view, row=None):
    return {n["props"]["title"]: [c["props"]["text"] for c in n["children"]] for n in nodes(inside(view, row)) if n["type"].endswith("Metadata.TagList")}


def says(view):
    """The text of an empty list or of a Detail."""
    root = view["root"]
    if root["type"] == "Detail":
        return root["props"]["markdown"].replace("\\", "")
    return " ".join(f"{e['title']} {e['description']}" for e in items(view, "List.EmptyView"))


def fields(view):
    assert view["root"]["type"] == "Form", view["root"]["type"]
    return {n["props"]["id"]: n["props"] for n in nodes(view["root"]) if n["props"].get("id")}


def described(view):
    return " ".join(n["props"]["text"] for n in nodes(view["root"]) if n["type"] == "Form.Description")


def filled(view, **changes):
    """What the app would send for a form: what is in the fields, and what the user changed."""
    values = {name: field.get("value", field.get("defaultValue")) for name, field in fields(view).items()}
    assert set(changes) <= set(values), (changes, list(values))
    return {**values, **changes}


def errors(view):
    return {name for name, field in fields(view).items() if field.get("error")}


def options(view, field=None):
    """Titles and values of the menu beside the search field, or of the form field `field`."""
    root = next(n for n in nodes(view["root"]) if n["props"].get("id") == field) if field else view["root"]["props"]["searchBarAccessory"]
    kinds = ("Form.Dropdown.Item", "Form.TagPicker.Item") if field else ("List.Dropdown.Item",)
    return {n["props"]["title"]: n["props"]["value"] for n in nodes(root) if n["type"] in kinds}


def choose(port, session, view, title):
    """Uses the menu beside the search field."""
    assert title in options(view), (title, options(view))
    return port.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value=options(view)[title])


def change(port, session, view, field, value):
    """Changes a form field that answers at once."""
    return port.act(session, fields(view)[field]["actionId"], value=value)


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def sections(view):
    return titles(view, "List.Section")


def called(port, method):
    return [params for name, params in port.calls if name == method]


def asked(port):
    return called(port, "host.dialog.confirm")


def opened(port):
    return [params["target"] if "target" in params else params["url"] for params in called(port, "host.shell.open")]


def copied(port):
    params = called(port, "host.clipboard.write")[-1]
    return params["text"] if "text" in params else json.dumps(params, ensure_ascii=False)


def trays(port):
    return called(port, "host.tray.set")


def entries(port):
    return [entry["title"] for entry in trays(port)[-1]["items"]]


def click(port, title):
    menu = trays(port)[-1]
    entry = next(i for i in menu["items"] if i["title"] == title and i.get("kind") not in ("section", "separator"))
    port.request("background.event", resourceId=menu["resourceId"], actionId=entry["id"])


def pump(port, count):
    """Serves host calls of background work until the menu was drawn `count` times."""
    while len(trays(port)) < count:
        frame = port._frame(20)
        assert frame["type"] == "request", frame
        port._serve(frame)


def launched(port, command, preferences):
    """Opens the command that the last click asked for, the way the app does it."""
    asked_for = called(port, "host.window.launchCommand")[-1]
    assert asked_for["commandName"] == command, asked_for
    session = f"launched-{len(port.calls)}"
    return session, port.request("session.open", sessionId=session, commandName=command, argumentValues={}, preferences=preferences, launchContext=asked_for["launchContext"])


def fails_then_recovers(port, site, command, **more):
    """Opens a command while the service is broken in several ways, then again when it works."""
    session = view = None
    for down, words in [((503, "<h1>down</h1>"), "HTTP 503"), ((200, "no json"), "not valid JSON"), ((429, {}, {"Retry-After": "60"}), "limits")]:
        site.down = down
        if session is None:
            session, view = port.open(command, **more)
        else:
            view = press(port, session, view, "Refresh")
        assert words in says(view) and not titles(view), (words, says(view))
        assert "<h1>" not in json.dumps(view)
    site.down = None
    return session, press(port, session, view, "Refresh")


def ago(days):
    return (date.today() - timedelta(days=days)).isoformat()


# --- Raynab -----------------------------------------------------------------------------------

YNAB = {"apiToken": "ynab-secret-token"}
YNAB_SECRETS = [YNAB["apiToken"]]
B1 = "api.ynab.com/v1/budgets/b1"
DOLLARS = {"iso_code": "USD", "decimal_digits": 2, "decimal_separator": ".", "group_separator": ",", "currency_symbol": "$", "symbol_first": True, "display_symbol": True}


def ynab():
    def row(key, days, amount, payee, account, category=None, **more):
        names = {"c1": "Food", "c2": "Fun"}
        accounts = {"a1": "Checking", "a2": "Копилка"}
        return {"id": key, "date": ago(days), "amount": amount, "payee_id": f"p-{payee}", "payee_name": payee, "account_id": account, "account_name": accounts[account],
                "category_id": category, "category_name": names.get(category), "memo": None, "flag_color": None, "cleared": "uncleared", "approved": True,
                "transfer_account_id": None, "subtransactions": [], "deleted": False, **more}
    rows = {r["id"]: r for r in [
        row("t1", 5, -5000, "Кафе Мост", "a1", "c2", cleared="cleared", flag_color="red"),
        row("t5", 4, -1000, "Old", "a1", "c1", cleared="reconciled"),
        row("t2", 3, -7250, "Shop", "a1", approved=False, memo="Обед 😀"),
        row("t3", 2, 20000, "Work", "a2", "c1", approved=False),
        row("t4", 1, -3000, "Market", "a1", category_name="Split", subtransactions=[{"amount": -1000, "category_name": "Food"}, {"amount": -2000, "category_name": "Fun"}])]}
    account = lambda key, name, payee, **more: {"id": key, "name": name, "transfer_payee_id": payee, "closed": False, "on_budget": True, "balance": 1234560, "deleted": False, **more}
    category = lambda key, name, **more: {"id": key, "name": name, "hidden": False, "deleted": False, "budgeted": 50000, "activity": -30000, "balance": 20000, "goal_type": None, **more}
    food = category("c1", "Food", goal_type="NEED", goal_target=50000, goal_cadence=1, goal_cadence_frequency=1, goal_percentage_complete=40, goal_under_funded=30000, goal_creation_month="2026-01-01")
    groups = [{"id": "g1", "name": "Home", "categories": [food, category("c2", "Fun", balance=-5000)]},
              {"id": "g2", "name": "Credit Card Payments", "categories": [category("c9", "Visa")]}, {"id": "g3", "name": "Internal Master Category", "categories": [category("c8", "Inflow")]}]
    site = Site({})

    def reply(data):
        def answer(query, body, headers):
            if headers.get("authorization") != "Bearer ynab-secret-token":
                return 401, {"error": {"id": "401", "name": "unauthorized", "detail": "Unauthorized"}}
            found = data(query, body) if callable(data) else data
            return found if isinstance(found, tuple) else {"data": found}
        return answer

    def create(query, body):
        new = {**rows["t1"], **body["transaction"], "id": f"n{len(rows)}", "payee_name": "New"}
        rows[new["id"]] = new
        return 201, {"data": {"transaction": new}}

    def update(key):
        def answer(query, body):
            rows[key].update({k: v for k, v in body["transaction"].items() if k != "subtransactions"})
            return {"transaction": rows[key]}
        return answer

    def assign(query, body):
        food.update(body["category"])
        return {"category": food}
    this_month = datetime.now(timezone.utc).strftime("%Y-%m-01")
    table = {
        "GET api.ynab.com/v1/budgets": {"budgets": [{"id": "b1", "name": "Дом", "currency_format": DOLLARS}, {"id": "b2", "name": "Office", "currency_format": None}]},
        f"GET {B1}/transactions": lambda query, _: {"transactions": [r for r in rows.values() if r["date"] >= query["since_date"]]},
        f"POST {B1}/transactions": create,
        f"GET {B1}/scheduled_transactions": {"scheduled_transactions": [{**row("s1", 0, -900000, "Rent", "a1", "c1"), "date_first": ago(30), "date_next": ago(-3), "frequency": "monthly"}]},
        f"POST {B1}/scheduled_transactions": lambda _, body: (201, {"data": {"scheduled_transaction": body["scheduled_transaction"]}}),
        f"GET {B1}/accounts": {"accounts": [account("a1", "Checking", "tp1", direct_import_linked=True), account("a2", "Копилка", "tp2"), account("a3", "House", "tp3", on_budget=False), account("a4", "Gone", "tp4", closed=True)]},
        f"GET {B1}/payees": {"payees": [{"id": f"p-{name}", "name": name} for name in ("Кафе Мост", "Shop", "Market", "Old", "Work")] + [{"id": "tp1", "name": "Transfer : Checking"}]},
        f"GET {B1}/categories": {"category_groups": groups},
        f"GET {B1}/months/current": {"month": {"month": this_month, "budgeted": 100000, "activity": -60000, "to_be_budgeted": 7000, "income": 300000, "age_of_money": 12}},
        f"PATCH {B1}/months/{this_month}/categories/c1": assign,
    }
    for key in rows:
        table[f"PUT {B1}/transactions/{key}"] = update(key)
        table[f"DELETE {B1}/transactions/{key}"] = lambda _, __, key=key: {"transaction": {**rows.pop(key), "deleted": True}}
    site.table = {name: reply(data) for name, data in table.items()}
    site.rows = rows
    return site


def budget(port, command, **more):
    """Opens a command, with the choice of the budget first."""
    session, view = port.open(command, preferences={**YNAB, **more})
    return session, press(port, session, view, "Select Budget", "Дом")


def test_raynab_active_budget(data):
    site = ynab()
    with drive(data, "raynab", site, YNAB_SECRETS) as port:
        session, view = port.open("activeBudget")
        assert "Set Up YNAB" in says(view) and not site.calls
        press(port, session, view, "Open Settings")
        press(port, session, view, "Open YNAB Developer Settings")
        assert called(port, "host.settings.open") and opened(port) == ["https://app.ynab.com/settings/developer"]
        _, view = port.open("activeBudget", preferences={"apiToken": "wrong"})
        assert "Token Not Accepted" in says(view) and action(view, "Open Settings")
        session, view = fails_then_recovers(port, site, "activeBudget", preferences=YNAB)
        assert titles(view) == ["Дом", "Office"] and extras(item(view, "Дом")) == []
        # Every other command asks for the budget first.
        other, asks = port.open("accounts", preferences=YNAB)
        assert titles(asks) == ["Дом", "Office"] and not site.sent("/accounts")
        view = press(port, session, view, "Select Budget", "Дом")
        assert "Active Budget Changed" in notice(view) and extras(item(view, "Дом")) == ["Active"]
        assert "Already the Active Budget" in notice(press(port, session, view, "Select Budget", "Дом"))
        assert titles(press(port, other, asks, "Refresh")) == ["Checking", "Копилка", "House", "Gone"]


def test_raynab_transactions(data):
    site = ynab()
    with drive(data, "raynab", site, YNAB_SECRETS) as port:
        session, view = budget(port, "transactions")
        assert titles(view) == ["Market", "Work", "Shop", "Old", "Кафе Мост"]
        assert item(view, "Shop")["subtitle"] == "-$7.25" and "Unreviewed" in extras(item(view, "Shop"))
        assert extras(item(view, "Market")) == ["Split", "Yesterday"] and "Reconciled" in extras(item(view, "Old"))
        before = len(site.calls)
        for text, found in [("account:checking", ["Market", "Shop", "Old", "Кафе Мост"]), ("type:inflow", ["Work"]), ("кафе", ["Кафе Мост"]), ("-account:checking", ["Work"]), ("amount:-7.25", ["Shop"]), ("я😀" * 400, [])]:
            view = port.search(session, text)
            assert titles(view) == found and view["root"]["props"]["__hasServerSearch"], text
        assert "No Transactions" in says(view)
        view = choose(port, session, port.search(session, ""), "Unreviewed")
        assert titles(view) == ["Work", "Shop"]
        view = choose(port, session, view, "Past Transactions")
        view = press(port, session, view, "Group by Account")
        assert sections(view) == ["Checking · -$16.25", "Копилка · $20.00"]
        view = press(port, session, view, "Group by Account ✓")
        view = press(port, session, view, "Sort by Amount, Highest First")
        assert titles(view)[:2] == ["Work", "Old"] and not sections(view)
        view = press(port, session, view, "Only Outflow")
        assert "Work" not in titles(view)
        view = press(port, session, press(port, session, view, "Only Outflow ✓"), "Show Flags")
        assert "⚑" in extras(item(view, "Кафе Мост"))
        assert len(site.calls) == before, "sorting and searching ask nothing"
        view = press(port, session, view, "Show Details")
        about = facts(view, "Shop")
        assert (about["Amount"], about["Memo"], about["Review"]) == ("-$7.25", "Обед 😀", "Not reviewed yet") and tags(view, "Shop")["Category"] == ["Not Specified"]
        assert tags(view, "Market")["Categories"] == ["Fun", "Food"]
        press(port, session, view, "Open in YNAB", "Work")
        assert opened(port)[-1] == "https://app.youneedabudget.com/b1/accounts/a2"
        view = press(port, session, view, "Show Last Week")
        assert site.calls[-1][1]["since_date"] == ago(7)
        view = choose(port, session, view, "Scheduled")
        assert titles(view) == ["Rent"] and facts(view, "Rent")["Frequency"] == "Repeats monthly"
        assert port.search(session, "nobody")["root"]["props"]["searchText"] == "nobody"


def test_raynab_long_periods(data):
    site = ynab()
    for row in site.rows.values():
        row["date"] = ago(200)
    with drive(data, "raynab", site, YNAB_SECRETS) as port:
        _, view = budget(port, "transactions")
        assert len(titles(view)) == 5 and len(site.sent(f"GET {B1}/transactions")) == 3, "month, quarter and year"
        before = len(site.calls)
        port.open("transactions", preferences=YNAB)
        assert len(site.calls) == before + 1, "the period that had something is remembered"


def test_raynab_review_and_delete(data):
    site = ynab()
    with drive(data, "raynab", site, YNAB_SECRETS) as port:
        session, view = budget(port, "transactions")
        port.say["response"] = 0
        view = press(port, session, view, "Approve Transaction", "Work")
        view = press(port, session, view, "Delete Transaction", "Old")
        assert [q["title"] for q in asked(port)] == ["Approve This Transaction?", "Delete This Transaction?"]
        assert "$20.00 · Work · Копилка" in asked(port)[0]["message"] and "-$1.00 · Old · Checking" in asked(port)[1]["message"]
        assert not site.sent("PUT") and not site.sent("DELETE") and "Old" in titles(view)
        port.say["response"] = 1
        view = press_twice(port, session, view, "Approve Transaction", "Work")
        assert "Transaction Approved" in notice(view) and "Unreviewed" not in extras(item(view, "Work"))
        assert [call[2] for call in site.sent("PUT")] == [{"transaction": {"approved": True}}]
        session, view = port.open("transactions", preferences=YNAB)
        view = press_twice(port, session, view, "Delete Transaction", "Old")
        assert "Transaction Deleted" in notice(view) and "Old" not in titles(view) and len(site.sent("DELETE")) == 1
        # No answer to a change: it is not sent again, and the list says what is so.
        session, view = port.open("transactions", preferences=YNAB)
        answer = site.table.pop(f"DELETE {B1}/transactions/t1")
        site.table[f"DELETE {B1}/transactions/t1"] = lambda *_: (503, "gone")
        view = press(port, session, view, "Delete Transaction", "Кафе Мост")
        assert "Not Sure It Worked" in notice(view) and len(site.sent("DELETE")) == 2 and "Кафе Мост" in titles(view)
        site.table[f"DELETE {B1}/transactions/t1"] = answer
        # With the setting off, the answer to the change is used and the list is not fetched again.
        session, view = port.open("transactions", preferences={**YNAB, "quickRevalidate": False})
        before = len(site.sent("GET"))
        view = press(port, session, view, "Delete Transaction", "Кафе Мост")
        assert "Кафе Мост" not in titles(view) and len(site.sent("GET")) == before


def test_raynab_edit(data):
    site = ynab()
    with drive(data, "raynab", site, YNAB_SECRETS) as port:
        session, view = budget(port, "transactions")
        # Without a category there is nothing to approve yet, so the form opens.
        form = press(port, session, view, "Approve Transaction", "Shop")
        values = filled(form)
        assert (values["amount"], values["date"], values["payee"], values["memo"]) == ("-7.25", ago(3), "p-Shop", "Обед 😀") and not asked(port)
        view = press(port, session, form, "Save Changes…", **values)
        assert "Check the Form" in notice(view) and errors(view) == {"category"}
        view = press_twice(port, session, view, "Save Changes…", **filled(view, amount="-8", category=["Food"]))
        question = asked(port)[-1]
        assert question["title"] == "Change This Transaction?" and "Amount: -$7.25 → -$8.00" in question["message"] and "Category: none → Food" in question["message"]
        assert "Transaction Changed" in notice(view) and item(view, "Shop")["subtitle"] == "-$8.00"
        assert [call[2] for call in site.sent("PUT")] == [{"transaction": {"amount": -8000, "category_id": "c1", "approved": True}}]
        session, view = port.open("transactions", preferences=YNAB)
        form = press(port, session, view, "Edit Transaction", "Market")
        assert "amount" not in fields(form) and "category" not in fields(form)
        view = press(port, session, form, "Save Changes…", **filled(form))
        assert "Nothing Changed" in notice(view) and len(asked(port)) == 1
        view = press(port, session, view, "Save Changes…", **filled(view, memo="Рынок", flag="blue"))
        assert site.sent("PUT")[-1][2] == {"transaction": {"memo": "Рынок", "flag_color": "blue", "approved": True}}
        assert "already reconciled" in says(press(port, session, view, "Edit Transaction", "Old"))


def test_raynab_create(data):
    site = ynab()
    with drive(data, "raynab", site, YNAB_SECRETS) as port:
        session, view = budget(port, "transaction")
        assert filled(view)["date"] == ago(0) and options(view, "category") == {name: name for name in ("Food", "Fun", "Inflow")}
        assert "Transfer : Checking" not in options(view, "payee") and "House" not in options(view, "account")
        view = press(port, session, view, "Create Transaction…", **filled(view, amount="12.345"))
        assert errors(view) == {"amount", "account", "category"} and not asked(port) and not site.sent("POST")
        good = {"amount": "-1,012.50", "payee": "p-Shop", "account": "a1", "category": ["Food"], "memo": "Чай"}
        port.say["response"] = 0
        view = press(port, session, view, "Create Transaction…", **filled(view, **good))
        assert "Spending of $1,012.50 from Checking" in asked(port)[-1]["message"] and not site.sent("POST")
        assert filled(view)["amount"] == "-1,012.50", "what was typed stays"
        port.say["response"] = 1
        view = press_twice(port, session, view, "Create Transaction…", **filled(view))
        assert "Transaction Created" in notice(view) and filled(view)["amount"] == "" and len(site.sent("POST")) == 1
        assert site.sent("POST")[0][2] == {"transaction": {"account_id": "a1", "date": ago(0), "amount": -1012500, "payee_id": "p-Shop", "payee_name": None, "category_id": "c1", "memo": "Чай", "cleared": "uncleared", "approved": True}}

        session, view = port.open("transaction", preferences=YNAB)
        change(port, session, view, "amount", "10")
        view = change(port, session, view, "category", ["Food", "Fun"])
        assert (filled(view)["split-0"], filled(view)["split-1"]) == ("5.00", "5.00")
        view = change(port, session, view, "split-0", "3")
        assert filled(view)["split-1"] == "7.00"
        split = {"amount": "10", "account": "a1", "category": ["Food", "Fun"], "split-0": "3"}
        view = press(port, session, view, "Create Transaction…", **filled(view, **split, **{"split-1": "6"}))
        assert asked(port)[-1]["title"] == "The Shares Do Not Add Up" and len(site.sent("POST")) == 1 and filled(view)["split-0"] == "5.00"
        answer = site.table[f"POST {B1}/transactions"]
        site.table[f"POST {B1}/transactions"] = lambda *_: (504, "slow")
        view = press(port, session, view, "Create Transaction…", **filled(view, **{**split, "split-1": "7"}))
        assert "Not Sure It Worked" in notice(view) and len(site.sent("POST")) == 2
        assert [part["amount"] for part in site.sent("POST")[-1][2]["transaction"]["subtransactions"]] == [3000, 7000]
        site.table[f"POST {B1}/transactions"] = answer
        press(port, session, view, "Create Transaction…", **filled(view))
        assert "could make a second one" in asked(port)[-1]["message"] and len(site.sent("POST")) == 3

        session, view = port.open("transaction", preferences=YNAB)
        view = change(port, session, view, "transfer", True)
        assert "category" not in fields(view) and "payee" not in fields(view)
        view = press(port, session, view, "Create Transaction…", **filled(view, amount="50", account="a1", **{"from": "a1"}))
        assert errors(view) == {"from"}
        press(port, session, view, "Create Transaction…", **filled(view, account="a2"))
        sent = site.sent("POST")[-1][2]["transaction"]
        assert "$50.00 moves from Checking to Копилка" in asked(port)[-1]["message"] and (sent["payee_id"], sent["amount"], sent["category_id"]) == ("tp1", 50000, None)
        session, view = port.open("transaction", preferences=YNAB)
        view = press(port, session, view, "Type a New Payee")
        press(port, session, view, "Create Transaction…", **filled(view, amount="1", account="a1", category="Food", payee_name="Новый"))
        assert site.sent("POST")[-1][2]["transaction"]["payee_name"] == "Новый"


def test_raynab_schedule(data):
    site = ynab()
    with drive(data, "raynab", site, YNAB_SECRETS) as port:
        session, view = budget(port, "scheduleTransaction")
        assert filled(view)["date"] == ago(-1)
        good = {"amount": "-900", "account": "a1", "category": ["Food"], "frequency": "monthly"}
        view = press(port, session, view, "Schedule Transaction…", **filled(view, **good, date=ago(0)))
        assert errors(view) == {"date"} and not asked(port)
        view = press_twice(port, session, view, "Schedule Transaction…", **filled(view, date=ago(-1)))
        assert "Transaction Scheduled" in notice(view) and "monthly from" in asked(port)[-1]["message"] and len(asked(port)) == 1
        assert [call[2] for call in site.sent("POST")] == [{"scheduled_transaction": {"frequency": "monthly", "account_id": "a1", "date": ago(-1), "amount": -900000, "payee_id": None, "payee_name": None, "category_id": "c1"}}]


def test_raynab_accounts_and_month(data):
    site = ynab()
    with drive(data, "raynab", site, YNAB_SECRETS) as port:
        session, view = budget(port, "accounts")
        assert extras(item(view, "Checking")) == ["$1,234.56", "Linked"] and extras(item(view, "Gone")) == ["Closed", "$1,234.56"] and item(view, "House")["subtitle"] == "Tracking"
        found = press(port, session, view, "Show Related Transactions", "Копилка")
        assert titles(found) == ["Work"] and found["root"]["props"]["searchText"] == "account:копилка"
        view = back(port, session, found)
        assert filled(press(port, session, view, "Create New Transaction", "Копилка"))["account"] == "a2"

        session, view = port.open("budget", preferences=YNAB)
        assert sections(view) == ["Home", "Credit Card Payments"] and extras(item(view, "Food")) == ["$50.00 every month", "$20.00"]
        view = press(port, session, view, "Show Progress")
        assert extras(item(view, "Food")) == ["●●●●○○○○○○ 40%"] and extras(item(view, "Fun")) == ["No goal"]
        view = press(port, session, view, "Show Details")
        assert tags(view, "Fun")["Status"] == ["Overspent"] and facts(view, "Food")["Activity"] == "-$30.00"
        month = press(port, session, view, "Show Monthly Budget")
        assert "Ready to Assign: $7.00" in says(month).replace("*", "") and "12 days" in says(month)
        view = back(port, session, month)
        form = press(port, session, view, "Edit Category", "Food")
        assert filled(form) == {"budgeted": "50.00"}
        view = press(port, session, form, "Change Budget…", budgeted="50")
        assert "Same Amount" in notice(view) and not asked(port)
        view = press(port, session, view, "Change Budget…", budgeted="1e3")
        assert errors(view) == {"budgeted"} and not asked(port)
        port.say["response"] = 0
        view = press(port, session, view, "Change Budget…", budgeted="75")
        assert "from $50.00 to $75.00" in asked(port)[0]["message"] and not site.sent("PATCH")
        port.say["response"] = 1
        view = press_twice(port, session, view, "Change Budget…", budgeted="75")
        assert [call[2] for call in site.sent("PATCH")] == [{"category": {"budgeted": 75000}}] and "Budget Changed" in notice(view)
        assert facts(view, "Food")["Budgeted"] == "$75.00"


def test_raynab_menu(data):
    site = ynab()
    with drive(data, "raynab", site, YNAB_SECRETS, LAUNCH) as port:
        budget(port, "activeBudget")
        _, reply = port.open("unreviewed", preferences=YNAB)
        assert "is now in the" in notice(reply) and trays(port)[-1]["tooltip"] == "2 transactions to review"
        click(port, "Review All Transactions")
        assert titles(launched(port, "transactions", YNAB)[1]) == ["Work", "Shop"]
        click(port, "Review 1 transaction")
        assert titles(launched(port, "transactions", YNAB)[1]) == ["Shop"], "the first account of the menu"
    site.down = (503, "down")
    with drive(data, "raynab", site, YNAB_SECRETS, LAUNCH) as port:
        port.request("background.activate", key="unreviewed", data={})
        pump(port, 1)
        assert "HTTP 503" in trays(port)[-1]["tooltip"]
        site.down = None
        click(port, "Refresh Now")
        assert "Review All Transactions" in entries(port)
        session, view = port.open("transactions", preferences=YNAB)
        press(port, session, view, "Approve Transaction", "Work")
        pump(port, 3)
        assert trays(port)[-1]["tooltip"] == "1 transaction to review", "a change reaches the menu"
        click(port, "Remove This Item")
        assert called(port, "host.background.release") and called(port, "host.tray.remove") and not list(data.rglob("menu-bar-access*"))


# --- Mercury ----------------------------------------------------------------------------------

BANK = "api.mercury.com/api/v1"
SHOP, HOME = "secret-token:mercury_shop", "secret-token:mercury_home"
STORAGE = "https://files.example.com/vault/s1.pdf?signature=storage-secret"
BANK_SECRETS = [SHOP, HOME, "storage-secret"]
PDF = b"%PDF-1.7 invented"


def mercury():
    account = lambda key, name, balance, status="active", **more: {"id": key, "name": name, "nickname": None, "kind": "checking", "status": status, "currentBalance": balance, "availableBalance": balance,
                                                                  "accountNumber": "000111222333", "routingNumber": "091000001", "legalBusinessName": "Big | LLC", "dashboardLink": f"https://app.mercury.com/accounts/{key}", **more}
    payment = lambda key, amount, name, created, **more: {"id": key, "accountId": "a1", "amount": amount, "counterpartyName": name, "createdAt": created, "postedAt": created, "status": "sent", "kind": "externalTransfer",
                                                         "dashboardLink": f"https://app.mercury.com/transactions/{key}", "note": None, "attachments": [], "cardId": None, "mercuryCategory": None, **more}
    payments = [
        payment("p1", -6.75, "Кафе Мост", "2026-01-05T12:00:00Z", kind="debitCardTransaction", cardId="k1", mercuryCategory="Restaurants", note="Обед 😀",
                attachments=[{"attachmentType": "receipt", "fileName": "r.pdf", "url": "https://receipts.example.com/r"}]),
        payment("p2", 1900, "Client, Inc", "2026-01-07T12:00:00Z"),
        payment("p3", -20.1, "=Broken", "2026-01-06T12:00:00Z", status="failed", reasonForFailure="No such account", postedAt=None)]
    card = lambda key, name, last, status, **more: {"id": key, "accountId": "a1", "status": status, "type": "virtual", "kind": "debit", "nameOnCard": name, "nickname": None, "lastFour": last,
                                                   "expiration": {"month": 9, "year": 2027}, "spendLimit": {"amountCents": 50000, "interval": "monthly"}, **more}
    statement = lambda key, start, **more: {"id": key, "startDate": start, "endDate": start[:8] + "28", "endingBalance": 12.5, "downloadUrl": f"https://{BANK}/statements/{key}/pdf", **more}
    entry = lambda key, days, kind, amount, balance, **more: {"id": key, "canonicalDay": ago(days), "type": kind, "amount": amount, "balance": balance, "description": "", **more}
    site = Site({})
    site.tokens = {SHOP, HOME}

    def own(answers):
        """An answer for each token. A login without an entry has no access."""
        def answer(query, body, headers):
            token = headers.get("authorization", "").removeprefix("Bearer ")
            if token not in site.tokens:
                return 401, {"errors": {"message": "No matching token found"}}
            found = answers.get(token, (403, {"errors": {"message": "Not for you"}}))
            return found(query) if callable(found) else found
        return answer

    def search(query):
        assert query["limit"] == "500" and query["order"] == "desc", query
        words = query.get("search", "").lower()
        fits = lambda row: words in row["counterpartyName"].lower() and query.get("status", row["status"]) == row["status"] and query.get("cardId", row["cardId"]) == row["cardId"] and query.get("mercuryCategory", row["mercuryCategory"]) == row["mercuryCategory"]
        return {"transactions": [row for row in payments if fits(row)]}
    shop = lambda data: own({SHOP: data, HOME: {name: [] for name in data} if isinstance(data, dict) else {"transactions": []}})
    site.table = {
        f"GET {BANK}/organization": own({SHOP: {"organization": {"id": "o1", "legalBusinessName": "Big LLC", "kind": "business", "dbas": [{"dbaName": "Shop", "dbaIsDefault": True}]}},
                                         HOME: {"organization": {"id": "o2", "legalBusinessName": "Личный", "kind": "personal", "dbas": []}}}),
        f"GET {BANK}/accounts": own({SHOP: lambda query: {"accounts": [account("a3", "Old Account", 5, "archived")]} if query.get("start_after") else
                                     {"accounts": [account("a1", "Mercury Checking", 1234.56), account("a2", "Копилка", 10.1, kind="savings")], "page": {"nextPage": "a2"}},
                                     HOME: {"accounts": [account("h1", "Mercury Checking", 0.29)]}}),
        f"GET {BANK}/credit": own({SHOP: {"accounts": [{"id": "c1", "status": "active", "currentBalance": -50, "availableBalance": 950}]}}),
        f"GET {BANK}/treasury": own({SHOP: {"accounts": [{"id": "t1", "status": "active", "currentBalance": 10000, "availableBalance": 10000, "netReturns": [{"month": "2026-01-01", "netAmount": 12.5, "dividends": [{"id": "cusip:12A", "securityName": "Money Fund"}]}]}]}}),
        f"GET {BANK}/cards": own({SHOP: {"cards": [card("k1", "Ann Мост", "4242", "active"), card("k2", "Bob", "1111", "frozen", nickname="Ads", accountId="c1", kind="credit")]}, HOME: {"cards": []}}),
        f"GET {BANK}/transactions": shop(search),
        f"GET {BANK}/account/a1/transactions": own({SHOP: search}),
        f"GET {BANK}/account/a2/transactions": own({SHOP: {"transactions": []}}),
        f"GET {BANK}/account/a1/statements": own({SHOP: {"statements": [statement("s0", "2025-12-01"), statement("s1", "2026-01-01"), statement("s2", "2026-02-01")]}}),
        f"GET {BANK}/account/a2/statements": own({SHOP: {"statements": [statement("s9", "2026-02-01")]}}),
        f"GET {BANK}/account/a3/statements": own({SHOP: {"statements": []}}),
        f"GET {BANK}/treasury/t1/statements": own({SHOP: {"statements": [statement("s5", "2025-01-01", documentType="1099")]}}),
        f"GET {BANK}/statements/s1/pdf": lambda *_: (302, "", {"Location": STORAGE}),
        "GET files.example.com/vault/s1.pdf": lambda *_: (200, PDF),
        f"GET {BANK}/statements/s2/pdf": own({SHOP: (200, PDF)}),
        f"GET {BANK}/statements/s9/pdf": own({SHOP: (200, "<html>later</html>")}),
        f"GET {BANK}/treasury/t1/transactions": own({SHOP: lambda query: {"transactions": [entry("y1", 9, "depositComplete", 9000, 9000)]} if query.get("cursor") else {"transactions": [
            entry("y5", 1, "valuationChangePosted", -0.5, 10000), entry("y4", 1, "dividendPosted", 12.5, 10000.5, security="cusip:12A"), entry("y3", 3, "mercuryFeePosted", -12, 9988),
            entry("y2", 4, "depositComplete", 1000, 10000, description="From Checking 😀")], "cursor": "next"}}),
    }
    return site


@contextmanager
def bank(data, site, effects=None):
    """Mercury with a Downloads folder of its own."""
    folder = data / "saved files"
    folder.mkdir(exist_ok=True)
    with drive(data, "mercury", site, BANK_SECRETS, {"host.shell.reveal": True, **(effects or {})}, {"TEZBAR_W17_DOWNLOADS": str(folder)}) as port:
        port.folder = folder
        yield port
    for file in data.rglob("*"):
        assert file.parent == folder or not file.is_file() or b"000111222333" not in file.read_bytes(), "no account number is kept readable"


OLD_KEY = {"apiKey": SHOP}


def saved_files(port):
    return sorted(file.name for file in port.folder.iterdir())


def test_mercury_accounts(data):
    site = mercury()
    with bank(data, site) as port:
        session, view = port.open("view-transactions")
        assert "Add a Mercury Account" in says(view) and not site.calls
        press(port, session, view, "Open Mercury Token Settings")
        assert opened(port) == ["https://app.mercury.com/settings/tokens"]
        form = press(port, session, view, "Add Account")
        form = press(port, session, form, "Add Account", token=" ")
        assert errors(form) == {"token"} and not site.calls
        form = press(port, session, form, "Add Account", token="wrong")
        assert "Token Not Accepted: No matching token found" in notice(form)
        view = press(port, session, form, "Add Account", token=f" {SHOP} ")
        assert "Account Added: Shop" in notice(view) and titles(view) == ["Mercury Checking", "Копилка", "Treasury", "Mercury Credit"]
        assert sections(view) == ["Shop · Business · $11,244.66 · $50.00 owed"]
        assert item(view, "Treasury")["subtitle"] == "$10,000.00 · +$12.50 in January" and item(view, "Mercury Credit")["subtitle"] == "$50.00 owed · $950.00 available"
        view = choose(port, session, view, "All Accounts")
        assert extras(item(view, "Old Account"))[0] == "Archived"
        view = choose(port, session, view, "Active Accounts")
        view = press(port, session, view, "Leave Out of the Total", "Копилка")
        assert "Left Out of the Total" in notice(view) and extras(item(view, "Копилка"))[0] == "Not in the total"
        press(port, session, view, "Copy Account Number", "Копилка")
        assert copied(port) == "000111222333"
        press(port, session, view, "Copy Wire Details", "Копилка")
        assert "Beneficiary      Big | LLC\nAccount number   000111222333\nRouting (ABA)    091000001" in copied(port)
        press(port, session, view, "Open in Browser", "Копилка")
        assert opened(port)[-1] == "https://app.mercury.com/accounts/a2"
        wire = press(port, session, view, "View Wire Details", "Копилка")
        assert "| Beneficiary | Big | LLC |" in says(wire)
        wire = press(port, session, wire, "Save Wire Details")
        assert len(saved_files(port)) == 1 and saved_files(port)[0].startswith("mercury-wire-details-копилка-")
        press(port, session, wire, "Show Saved File")
        assert called(port, "host.shell.reveal")[-1]["path"].endswith(saved_files(port)[0])
        view = back(port, session, wire)

        form = press(port, session, view, "Add Account", "Копилка")
        view = press(port, session, form, "Add Account", token=HOME)
        assert sections(view) == ["Shop · Business · $11,244.66 · $50.00 owed", "Личный · Personal · $0.29"]
        form = press(port, session, view, "Update Token for Shop", "Копилка")
        form = press(port, session, form, "Update Token", token=HOME)
        assert "That token belongs to Личный, not to Shop" in notice(form)
        view = press(port, session, form, "Update Token", token=SHOP)
        assert "Account Updated" in notice(view) and len(sections(view)) == 2
        port.say["response"] = 0
        view = press(port, session, view, "Remove Личный")
        assert asked(port)[-1]["title"] == "Remove Личный?" and len(sections(view)) == 2
        port.say["response"] = 1
        view = press(port, session, view, "Remove Личный")
        assert "Account Removed" in notice(view) and len(sections(view)) == 1


def test_mercury_trouble(data):
    site = mercury()
    with bank(data, site) as port:
        session, view = port.open("view-transactions", preferences=OLD_KEY)
        assert "Mercury Checking" in titles(view), "the token from the old setting is taken over"
        for down, words in [((503, "<h1>down</h1>"), "HTTP 503"), ((200, "no json"), "unreadable"), ((429, {}, {"Retry-After": "60"}), "limits")]:
            site.down = down
            view = press(port, session, view, "Refresh")
            row = item(view, "Could not load the balances of Shop")
            assert words in row["subtitle"] and "Balances from" in row["subtitle"] and "Mercury Checking" in titles(view), row
        site.down = None
        view = press(port, session, view, "Try Again")
        assert titles(view)[0] == "Mercury Checking"
        site.tokens.remove(SHOP)
        view = press(port, session, view, "Refresh")
        assert "Mercury rejected the token for Shop" in titles(view)
        form = press(port, session, view, "Update Token", "Mercury rejected the token for Shop")
        site.tokens.add(SHOP)
        view = press(port, session, form, "Update Token", token=SHOP)
        assert titles(view)[0] == "Mercury Checking"
        view = press(port, session, view, "Remove Shop")
        assert "Add a Mercury Account" in says(view)
        _, view = port.open("view-transactions", preferences=OLD_KEY)
        assert "Add a Mercury Account" in says(view), "a removed login does not come back from the old setting"


def test_mercury_failures_of_lists(data):
    site = mercury()
    with bank(data, site) as port:
        port.open("view-transactions", preferences=OLD_KEY)
        for command, what, first in [("search-transactions", "transactions", "Client, Inc"), ("view-cards", "cards", "Ann Мост"), ("view-statements", "accounts", "February 2026")]:
            site.down = (503, "<h1>down</h1>")
            session, view = port.open(command, preferences=OLD_KEY)
            assert titles(view) == [f"Could not load the {what} of Shop"] and "HTTP 503" in items(view)[0]["subtitle"], (command, titles(view))
            site.down = None
            assert titles(press(port, session, view, "Try Again"))[0] == first, command


def test_mercury_transactions(data):
    site = mercury()
    with bank(data, site) as port:
        session, view = port.open("search-transactions", preferences=OLD_KEY)
        assert titles(view) == ["Client, Inc", "=Broken", "Кафе Мост"] and len(sections(view)) == 3
        assert extras(item(view, "Кафе Мост")) == ["Restaurants", "−$6.75"] and extras(item(view, "=Broken")) == ["Failed", "−$20.10"] and item(view, "Кафе Мост")["subtitle"] == "Обед 😀"
        press(port, session, view, "Open Receipt", "Кафе Мост")
        press(port, session, view, "Open in Mercury", "Кафе Мост")
        assert opened(port) == ["https://receipts.example.com/r", "https://app.mercury.com/transactions/p1"]
        press(port, session, view, "Copy Merchant", "Кафе Мост")
        assert copied(port) == "Кафе Мост"
        view = press(port, session, view, "Copy as Text", "Кафе Мост")
        assert copied(port).startswith("Кафе Мост\n−$6.75 · Sent\n\nMerchant ") and "Ann Мост ••4242" in copied(port)
        view = press(port, session, view, "Show Sidebar")
        assert facts(view, "=Broken")["Reason"] == "No such account" and facts(view, "Кафе Мост")["Account"] == "Mercury Checking" and tags(view, "=Broken")["Status"] == ["Failed"]
        view = press(port, session, view, "Hide Sidebar")

        view = press(port, session, view, "Export 3 Transactions as CSV")
        assert "Saved 3 Transactions" in notice(view)
        text = (port.folder / saved_files(port)[0]).read_text(encoding="utf-8")
        assert text.startswith("Date,Name,Amount,Status,") and '"Client, Inc",1900.00,sent,Mercury Checking,' in text and "'=Broken,-20.10,failed," in text
        view = press(port, session, view, "Export 3 Transactions as Markdown")
        press(port, session, view, "Show Saved File")
        assert called(port, "host.shell.reveal")[-1]["path"].endswith(".md") and len(saved_files(port)) == 2

        page = press(port, session, view, "Show Details", "Кафе Мост")
        assert titles(page)[:3] == ["Amount", "Merchant", "Status"] and extras(item(page, "Card")) == ["Ann Мост ••4242"]
        press(port, session, page, "Copy as CSV")
        assert "Кафе Мост,-6.75,sent" in copied(port)
        view = back(port, session, page)

        view = port.search(session, "кафе")
        assert titles(view) == ["Кафе Мост"] and site.calls[-1][1]["search"] == "кафе"
        view = port.search(session, "nothing 😀")
        assert "No Transactions Match “nothing 😀”" in says(view) and view["root"]["props"]["searchText"] == "nothing 😀"
        view = choose(port, session, port.search(session, ""), "Копилка")
        assert "No Transactions Yet" in says(view) and site.calls[-1][0].endswith("/account/a2/transactions")
        view = press(port, session, view, "Search All Accounts")
        assert len(titles(view)) == 3

        session, view = port.open("view-transactions", preferences=OLD_KEY)
        view = press(port, session, view, "View Transactions", "Mercury Checking")
        assert list(options(view)) == ["All Transactions", "Pending", "Failed", "Restaurants"]
        assert titles(choose(port, session, view, "Failed")) == ["=Broken"] and site.calls[-1][1]["status"] == "failed"


def test_mercury_cards(data):
    site = mercury()
    with bank(data, site) as port:
        session, view = port.open("view-cards", preferences=OLD_KEY)
        assert titles(view) == ["Ann Мост"] and sections(view) == ["Mercury Checking · 1 card"]
        assert extras(item(view, "Ann Мост")) == ["$500/month", "Exp 09/27", "Virtual", "Debit", "Active"]
        view = choose(port, session, view, "All Cards")
        assert titles(view) == ["Ann Мост", "Ads"] and sections(view)[1] == "Mercury Credit · 1 card"
        press(port, session, view, "Copy Last Four Digits", "Ads")
        assert copied(port) == "1111"
        found = press(port, session, view, "View Transactions", "Ann Мост")
        assert titles(found) == ["Кафе Мост"] and site.calls[-1][1]["cardId"] == "k1"
        _, view = port.open("view-cards")
        assert len(titles(view)) == 2, "the filter is remembered"
        assert all(call[0].startswith("GET ") for call in site.calls), "nothing here changes a card"


def test_mercury_statements(data):
    site = mercury()
    with bank(data, site) as port:
        port.open("view-transactions", preferences=OLD_KEY)
        session, view = port.open("view-statements")
        assert titles(view) == ["February 2026", "January 2026", "December 2025", "February 2026"] and sections(view) == ["Mercury Checking · 3 statements", "Копилка · 1 statement"]
        assert extras(item(view, "January 2026")) == ["Ending $12.50"]
        view = press(port, session, view, "Download Statement", "January 2026")
        assert "Downloaded January 2026" in notice(view) and (port.folder / "Mercury Checking 2026-01.pdf").read_bytes() == PDF
        stored = site.sent("files.example.com")
        assert len(stored) == 1 and "authorization" not in stored[0][3], "the storage service never sees the token"
        before = len(site.calls)
        press(port, session, view, "Open Statement PDF", "January 2026")
        assert opened(port)[-1].endswith("Mercury Checking 2026-01.pdf") and len(site.calls) == before
        press(port, session, view, "Show in Folder", "January 2026")
        assert called(port, "host.shell.reveal")[-1]["path"].endswith("2026-01.pdf")
        assert titles(choose(port, session, view, "Downloaded")) == ["January 2026"]

        session, view = port.open("view-statements")
        view = choose(port, session, view, "Mercury Checking")
        view = press(port, session, view, "Download All of 2026 (2 Statements)")
        assert "Downloaded 2 Statements" in notice(view)
        assert saved_files(port) == ["Mercury Checking 2026-01 2.pdf", "Mercury Checking 2026-01.pdf", "Mercury Checking 2026-02.pdf"], "no file is replaced"
        view = choose(port, session, view, "Копилка")
        view = press(port, session, view, "Download Statement", "February 2026")
        assert "Download Failed: Mercury did not send a PDF" in notice(view) and len(saved_files(port)) == 3
        view = choose(port, session, view, "Treasury")
        assert titles(view) == ["Form 1099 · 2025"] and extras(item(view, "Form 1099 · 2025"))[1] == "Tax Form"

        session, view = port.open("view-transactions")
        assert titles(press(port, session, view, "View Statements", "Копилка")) == ["February 2026"]


def test_mercury_treasury(data):
    site = mercury()
    with bank(data, site) as port:
        session, view = port.open("view-transactions", preferences=OLD_KEY)
        home = press(port, session, view, "View Treasury", "Treasury")
        assert "$10,000.00" in says(home) and "Dividend from Money Fund" in says(home) and "data:image/svg+xml;base64," in home["root"]["props"]["markdown"]
        about = facts(home)
        assert (about["Range"], about["Dividends"], about["Advisory Fees"], about["Put In, Net"]) == ("Last 3 Months", "$12.50", "$12.00", "$10,000.00") and tags(home)["Returns"] == ["+$0.00 (0.00%)"]
        view = press(port, session, home, "Show Last 7 Days")
        assert facts(view)["Range"] == "Last 7 Days" and action(view, "Show Last 7 Days ✓")
        view = press(port, session, view, "View All Activity")
        assert titles(view) == ["Dividend from Money Fund", "Advisory Fee", "From Checking 😀", "Deposit"]
        assert extras(item(view, "Advisory Fee")) == ["−$12.00", "Balance $9,988.00"]
        before = len(site.calls)
        view = choose(port, session, view, "Including Valuation Changes")
        assert titles(view)[0] == "Valuation Change"
        view = port.search(session, "checking")
        assert titles(view) == ["From Checking 😀"] and len(site.calls) == before
        press(port, session, view, "Copy Amount", "From Checking 😀")
        assert copied(port) == "+$1,000.00"
        site.down = (503, "down")
        view = press(port, session, view, "Refresh")
        assert "Could not load the Treasury history of Shop" in titles(view)
        site.down = None
        assert titles(press(port, session, view, "Try Again")) == ["From Checking 😀"]


def test_mercury_menu(data):
    site = mercury()
    with bank(data, site, LAUNCH) as port:
        _, reply = port.open("menu-bar-balance")
        assert "is now in the" in notice(reply) and not site.calls
        click(port, "Add a Mercury Account…")
        session, view = launched(port, "view-transactions", {})
        form = press(port, session, view, "Add Account")
        press(port, session, form, "Add Account", token=SHOP)
        while "Checking · $1,234.56" not in entries(port) or "Treasury · $10,000.00" not in entries(port):
            pump(port, len(trays(port)) + 1)
        assert trays(port)[-1]["title"] == "" and "Shop · $11,244.66" in entries(port) and "Credit · $50.00 owed" in entries(port)
        drawn = len(trays(port))
        click(port, "Show the Total in the Menu Bar")
        pump(port, drawn + 1)
        assert trays(port)[-1]["title"] == "$11,245"
        click(port, "Копилка")
        pump(port, drawn + 2)
        assert trays(port)[-1]["title"] == "$11,235" and next(i for i in trays(port)[-1]["items"] if i["title"] == "Копилка")["checked"] is False
        click(port, "Копилка · $10.10")
        _, view = launched(port, "search-transactions", {})
        assert site.calls[-1][0].endswith("/account/a2/transactions") and "No Transactions Yet" in says(view)
    before = len(site.sent("/accounts"))
    with bank(data, site, LAUNCH) as port:
        port.request("background.activate", key="menu-bar-balance", data={})
        pump(port, 1)
        assert trays(port)[-1]["title"] == "$11,235" and len(site.sent("/accounts")) == before, "young balances are not fetched again"
        site.down = (503, "down")
        click(port, "Refresh Now")
        assert "Mercury could not be reached. These balances may be old." in entries(port) and "Checking · $1,234.56" in entries(port)
        site.down = None
        click(port, "Refresh Now")
        assert "Mercury could not be reached. These balances may be old." not in entries(port)
        click(port, "Remove This Item")
        assert called(port, "host.tray.remove")


# --- Wise -------------------------------------------------------------------------------------

WISE = {"wiseReadApiToken": "wise-secret-token", "mainProfileId": "11"}
WISE_SECRETS = [WISE["wiseReadApiToken"]]
WISE_API = "api.transferwise.com"


def wise():
    balance = lambda key, code, value, name=None, kind="STANDARD": {"id": key, "currency": code, "name": name, "type": kind, "amount": {"value": value, "currency": code}, "cashAmount": {"value": value, "currency": code}, "reservedAmount": {"value": 0, "currency": code}}
    activity = lambda key, title, primary, description="", kind="CARD_PAYMENT", status="COMPLETED": {
        "type": kind, "resource": {"type": "CARD", "id": key}, "title": f"<strong>{title}</strong>", "description": description, "primaryAmount": primary, "secondaryAmount": "", "status": status, "createdOn": "2026-01-05T12:00:00Z"}

    def guarded(answer):
        def check(query, body, headers):
            if headers.get("authorization") != "Bearer wise-secret-token":
                return 401, {"error": "invalid_token"}
            return answer(query) if callable(answer) else answer
        return check
    rows = [activity("r1", "Кафе Мост", "4.50 EUR"), activity("r2", "Ann", "<positive>+ 5 EUR</positive>", kind="TRANSFER"), activity("r3", "Bob", "7 EUR", "Sent", "TRANSFER"), activity("r4", "Never", "1 EUR", status="CANCELLED")]
    table = {
        "v2/profiles": [{"id": 11, "type": "PERSONAL", "firstName": "Анна", "lastName": "К"}, {"id": 22, "type": "BUSINESS", "businessName": "Shop"}],
        "v4/profiles/11/balances": [balance(1, "EUR", 1234.5, "Main"), balance(2, "JPY", 1500), balance(3, "USD", 0), balance(4, "GBP", 0.29, "Отпуск 😀", "SAVINGS")],
        "v4/profiles/22/balances": [],
        "v1/profiles/11/activities": lambda query: {"activities": rows[: int(query["size"])], "cursor": None},
    }
    return Site({f"GET {WISE_API}/{path}": guarded(answer) for path, answer in table.items()})


def test_wise_views(data):
    site = wise()
    with drive(data, "wise-accounts", site, WISE_SECRETS) as port:
        session, view = port.open("get-profiles")
        assert "Set Up Wise" in says(view) and not site.calls
        press(port, session, view, "Open Wise Settings")
        assert opened(port) == ["https://wise.com/settings/"]
        assert "API Key Not Accepted" in says(port.open("get-profiles", preferences={"wiseReadApiToken": "wrong"})[1])
        session, view = fails_then_recovers(port, site, "get-profiles", preferences=WISE)
        assert titles(view) == ["Анна К", "Shop"] and item(view, "Shop")["subtitle"] == "22" and extras(item(view, "Shop")) == ["Business"]
        reply = press(port, session, view, "Copy Profile ID and Open Settings", "Shop")
        assert copied(port) == "22" and called(port, "host.settings.open") and "Copied Profile ID" in notice(reply)
        assert "No Balance Found" in says(press(port, session, reply, "Show Balances", "Shop"))

        session, view = port.open("get-balances", preferences=WISE)
        assert titles(view) == ["EUR 1,234.50", "JPY 1,500", "GBP 0.29"] and extras(item(view, "GBP 0.29")) == ["Отпуск 😀"] and tags(view, "GBP 0.29")["Type"] == ["Savings"]
        press(port, session, view, "Open in Browser", "GBP 0.29")
        press(port, session, view, "Copy Link", "GBP 0.29")
        assert opened(port)[-1] == copied(port) == "https://wise.com/balances/4"
        assert len(titles(port.open("get-balances", preferences={**WISE, "displayEmptyBalances": True})[1])) == 4
        assert "No Balance Found" in says(port.open("get-balances", preferences=WISE, arguments={"profileId": " 22 "})[1])
        assert "Profile Not Found" in says(port.open("get-balances", preferences=WISE, arguments={"profileId": "9/9"})[1])
        assert "Which Profile?" in says(port.open("get-balances", preferences={**WISE, "mainProfileId": ""})[1])

        session, view = port.open("get-transactions", preferences=WISE)
        assert titles(view) == ["Кафе Мост", "Ann", "Bob", "Never"] and site.calls[-1][1] == {"size": "100"}
        assert item(view, "Ann")["subtitle"] == "5 EUR" and extras(item(view, "Ann")) == ["<-"] and extras(item(view, "Bob")) == ["->"] and facts(view, "Ann")["Description"] == "Received"
        assert titles(choose(port, session, view, "Transfer")) == ["Ann", "Bob"]


def test_wise_menu(data):
    site = wise()
    with drive(data, "wise-accounts", site, WISE_SECRETS, TRAY) as port:
        port.open("display-balances", preferences={**WISE, "mainProfileId": ""})
        assert "Main Profile ID" in trays(port)[-1]["tooltip"] and not site.calls
        port.open("display-balances", preferences={**WISE, "mainProfileId": ""}, arguments={"profileId": "11"})
        assert {"EUR 1,234.50 · Main", "JPY 1,500", "Кафе Мост · 4.50 EUR", "Ann · + 5 EUR"} <= set(entries(port)) and "Never · 1 EUR" not in entries(port)
        assert "since" in site.sent("activities")[-1][1]
        click(port, "Кафе Мост · 4.50 EUR")
        assert opened(port)[-1] == "https://wise.com/transactions/activities/by-resource/CARD/r1"
    site.down = (503, "down")
    with drive(data, "wise-accounts", site, WISE_SECRETS, TRAY) as port:
        port.request("background.activate", key="display-balances", data={})
        pump(port, 1)
        assert "HTTP 503" in trays(port)[-1]["tooltip"]
        site.down = None
        click(port, "Refresh Now")
        assert "JPY 1,500" in entries(port)
        click(port, "Remove This Item")
        assert called(port, "host.background.release") and not list(data.rglob("menu-bar-access*"))


# --- Monzo ------------------------------------------------------------------------------------

MONZO = {"oauthClientId": "oauth2client_1", "oauthClientSecret": "monzo-client-secret"}
MONZO_API = "api.monzo.com"
MONZO_SECRETS = ["monzo-client-secret", "monzo-login-code", "monzo-access-", "monzo-refresh-"]


def monzo():
    site = Site({})
    site.number, site.approved, site.moves = 0, True, {}

    def token(query, body, headers):
        assert body["client_id"] == "oauth2client_1" and body["client_secret"] == "monzo-client-secret", body
        good = body["code"] == "monzo-login-code" if body["grant_type"] == "authorization_code" else body["refresh_token"] == f"monzo-refresh-{site.number}"
        if not good:
            return 401, {"code": "unauthorized", "message": "used"}
        site.number += 1
        return {"access_token": f"monzo-access-{site.number}", "refresh_token": f"monzo-refresh-{site.number}", "expires_in": 100000}

    def guarded(answer):
        def check(query, body, headers):
            if headers.get("authorization") != f"Bearer monzo-access-{site.number}":
                return 401, {"code": "unauthorized.bad_access_token"}
            if not site.approved:
                return 403, {"code": "forbidden.insufficient_permissions"}
            return answer(query, body) if callable(answer) else answer
        return check

    def move(kind):
        def answer(query, body):
            site.moves[body["dedupe_id"]] = (kind, body)
            return {"id": "pot_1"}
        return answer
    payment = lambda key, amount, **more: {"id": key, "amount": amount, "currency": "GBP", "local_amount": amount, "local_currency": "GBP", "created": "2026-01-05T12:00:00Z", "settled": "", "category": "eating_out", "metadata": {}, "description": "", **more}
    history = [payment(f"tx_{n}", -100, merchant={"name": f"Shop {n}", "emoji": "", "address": {}}) for n in range(100)]
    recent = [payment("tx_c", -350, merchant={"name": "Кафе Мост", "emoji": "🍰", "address": {"city": "London"}}, local_amount=-400, local_currency="EUR", metadata={"coin_jar_transaction": "x"}),
              payment("tx_j", -50, scheme="uk_retail_pot", metadata={"trigger": "coin_jar"}),
              payment("tx_a", 123456, scheme="p2p_payment", counterparty={"name": "Ann"}, metadata={"notes": ""}, category="income")]

    def transactions(query, body):
        assert query["account_id"] == "acc_1" and query["limit"] == "100" and query["expand[]"] == "merchant", query
        return {"transactions": recent if query["since"] == "tx_99" else history}
    pot = {"id": "pot_1", "name": "Отпуск 😀", "balance": 5000, "currency": "GBP", "goal_amount": 100000, "round_up": True, "deleted": False}
    table = {
        "GET accounts": {"accounts": [{"id": "acc_1", "type": "uk_retail", "closed": False, "account_number": "12345678", "sort_code": "040004", "owners": [{"preferred_name": "Анна"}]},
                                      {"id": "acc_2", "type": "uk_monzo_flex", "closed": False, "owners": []}, {"id": "acc_3", "type": "uk_retail", "closed": True}]},
        "GET pots": lambda query, _: {"pots": [pot, {**pot, "id": "pot_2", "name": "Gone", "deleted": True}]} if query["current_account_id"] == "acc_1" else (400, {"message": "no pots here"}),
        "GET balance": lambda query, _: {"balance": 123456, "total_balance": 128456, "currency": "GBP", "spend_today": -350} if query["account_id"] == "acc_1" else (404, {}),
        "GET transactions": transactions, "PUT pots/pot_1/deposit": move("deposit"), "PUT pots/pot_1/withdraw": move("withdraw"),
    }
    site.table = {key.replace(" ", f" {MONZO_API}/"): guarded(answer) for key, answer in table.items()}
    site.table[f"POST {MONZO_API}/oauth2/token"] = token
    return site


def connect(port, command="show_accounts"):
    session, view = port.open(command, preferences=MONZO)
    assert "Sign In to Monzo" in says(view)
    form = press(port, session, view, "Sign In with Monzo")
    state = dict(parse_qsl(urlsplit(opened(port)[-1]).query))["state"]
    return session, form, state


def test_monzo_sign_in(data):
    site = monzo()
    with drive(data, "monzo", site, MONZO_SECRETS) as port:
        session, view = port.open("show_accounts")
        assert "Set Up Monzo" in says(view) and "http://localhost/tezbar-monzo" in says(view)
        press(port, session, view, "Copy Redirect Address")
        press(port, session, view, "Open Monzo Developer Portal")
        assert copied(port) == "http://localhost/tezbar-monzo" and opened(port) == ["https://developers.monzo.com/apps/home"]
        session, form, state = connect(port)
        assert opened(port)[-1].startswith("https://auth.monzo.com/?client_id=oauth2client_1&redirect_uri=http%3A%2F%2Flocalhost%2Ftezbar-monzo&response_type=code&state=") and not site.calls
        form = press(port, session, form, "Connect", codeSecret="http://localhost/tezbar-monzo?code=monzo-login-code&state=other")
        assert errors(form) == {"codeSecret"} and "another sign-in" in notice(form) and not site.calls
        form = press(port, session, form, "Connect", codeSecret=f"http://localhost/tezbar-monzo?code=old&state={state}")
        assert "Monzo Refused the Sign-In" in notice(form)
        view = press(port, session, form, "Connect", codeSecret=f"http://localhost/tezbar-monzo?code=monzo-login-code&state={state}")
        assert "Monzo Connected" in notice(view) and sections(view) == ["Current Account", "Monzo Flex"]
        # The token is refused: it is renewed once, and the new pair is kept.
        site.number = 1
        kept = site.table[f"GET {MONZO_API}/accounts"]
        site.table[f"GET {MONZO_API}/accounts"] = lambda *call: (401, {}) if site.number == 1 else kept(*call)
        view = press(port, session, view, "Refresh")
        assert site.number == 2 and sections(view) == ["Current Account", "Monzo Flex"]
    with drive(data, "monzo", site, MONZO_SECRETS) as port:
        session, view = port.open("show_accounts", preferences=MONZO)
        assert sections(view) and site.number == 2, "the sign-in is kept"
        site.approved = False
        view = press(port, session, view, "Refresh")
        assert "Allow Access in the Monzo App" in says(view)
        site.approved = True
        view = press(port, session, view, "Refresh")
        port.say["response"] = 0
        view = press(port, session, view, "Sign Out", "Account")
        assert sections(view)
        port.say["response"] = 1
        assert "Sign In to Monzo" in says(press(port, session, view, "Sign Out", "Account")) and len(asked(port)) == 2 and not list(data.rglob("sign-in*"))


def signed_in(port, site, command):
    session, form, state = connect(port, command)
    return session, press(port, session, form, "Connect", codeSecret="monzo-login-code")


def test_monzo_accounts_and_payments(data):
    site = monzo()
    with drive(data, "monzo", site, MONZO_SECRETS) as port:
        signed_in(port, site, "show_accounts")
        session, view = fails_then_recovers(port, site, "show_accounts", preferences=MONZO)
        assert [i["title"] for i in items(view)] == ["Account", "Отпуск 😀", "Account"]
        about = facts(view, "Account")
        assert (about["Balance"], about["Total Including Pots"], about["Spent Today"], about["Sort Code"], about["Owner"]) == ("£1,234.56", "£1,284.56", "£3.50", "04-00-04", "Анна")
        assert facts(view, "Отпуск 😀") == {"Balance": "£50.00", "Goal": "£1,000.00", "Round-Ups": "Go into this pot"}
        press(port, session, view, "Copy Sort Code")
        assert copied(port) == "04-00-04"
        view = press(port, session, view, "View Transactions", "Account")
        assert titles(view)[:3] == ["Ann", "Кафе Мост", "Shop 99"] and len(titles(view)) == 100, "the newest first, without the round-up"
        assert extras(item(view, "Ann")) == ["+£1,234.56"] and extras(item(view, "Кафе Мост")) == ["£3.50"]
        about = facts(view, "Кафе Мост")
        assert (about["Local Amount"], about["Rounded Up"], about["Address"]) == ("-€4.00", "£0.50", "London") and tags(view, "Кафе Мост")["Category"] == ["Eating out"]
        more = port.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        assert len(titles(more)) == 102
        before = len(site.calls)
        assert titles(port.search(session, "кафе london")) == ["Кафе Мост"] and "matches" in says(port.search(session, "nobody")) and len(site.calls) == before


def test_monzo_transfer(data):
    site = monzo()
    with drive(data, "monzo", site, MONZO_SECRETS) as port:
        session, view = signed_in(port, site, "transfer_money")
        assert options(view, "source") == {"Choose…": "", "Current Account": "acc_1", "Pot: Отпуск 😀": "pot_1", "Monzo Flex": "acc_2"}
        view = change(port, session, view, "source", "acc_1")
        view = change(port, session, view, "destination", "acc_2")
        assert (filled(view)["source"], filled(view)["destination"]) == ("", "acc_2"), "two accounts do not fit together"
        view = press(port, session, view, "Transfer…", amount="0", source="", destination="acc_2")
        assert errors(view) == {"amount", "source"}
        view = press(port, session, view, "Transfer…", amount="1.005", source="acc_1", destination="acc_2")
        assert errors(view) == {"amount", "destination"} and not asked(port)
        good = {"amount": "1,012.50", "source": "acc_1", "destination": "pot_1"}
        port.say["response"] = 0
        view = press(port, session, view, "Transfer…", **good)
        assert asked(port)[-1]["title"] == "Transfer £1,012.50?" and "from your Current Account to the pot “Отпуск 😀”" in asked(port)[-1]["message"]
        assert not site.sent("PUT") and filled(view) == good
        port.say["response"] = 1
        # The connection breaks after Monzo took the order. The second try carries the same mark.
        take = site.table[f"PUT {MONZO_API}/pots/pot_1/deposit"]
        site.table[f"PUT {MONZO_API}/pots/pot_1/deposit"] = lambda *call: (take(*call), (502, "lost"))[1]
        view = press_twice(port, session, view, "Transfer…", **good)
        assert "Not Sure It Worked" in notice(view) and len(site.sent("PUT")) == 1
        site.table[f"PUT {MONZO_API}/pots/pot_1/deposit"] = take
        view = press(port, session, view, "Transfer…", **good)
        assert "Transferred £1,012.50" in notice(view) and len(site.sent("PUT")) == 2 and len(site.moves) == 1, "one transfer for Monzo"
        (kind, body), = site.moves.values()
        assert kind == "deposit" and (body["amount"], body["source_account_id"]) == ("101250", "acc_1") and len(body["dedupe_id"]) == 32
        view = press(port, session, view, "Transfer…", **good)
        assert len(site.moves) == 2, "the same transfer again, on purpose, is a new one"
        press(port, session, view, "Transfer…", amount="5", source="pot_1", destination="acc_1")
        kind, body = list(site.moves.values())[-1]
        assert kind == "withdraw" and (body["amount"], body["destination_account_id"]) == ("500", "acc_1")


# --- Fake Financial Data ----------------------------------------------------------------------

def valid_iban(text):
    number = "".join(str(int(c, 36)) for c in text[4:] + text[:4])
    return 15 <= len(text) <= 34 and text[:2].isalpha() and int(number) % 97 == 1


def test_fake_financial_data(data):
    shapes = {"copy-iban": valid_iban, "copy-swift": re.compile(r"[A-Z]{8}").fullmatch, "copy-account-number": re.compile(r"\d{15}").fullmatch, "copy-sort-code": re.compile(r"\d{6}").fullmatch}
    with drive(data, "fake-financial-data", Site({}), effects=TRAY) as port:
        for command, fits in shapes.items():
            made = set()
            for _ in range(5):
                _, reply = port.open(command)
                made.add(copied(port))
                assert fits(copied(port)) and notice(reply) == f"Copied {copied(port)}", copied(port)
            assert len(made) > 1, "not always the same"
        _, reply = port.open("menu-bar-commands")
        assert "is now in the" in notice(reply)
        for title, command in [("IBAN", "copy-iban"), ("SWIFT Code", "copy-swift"), ("Account Number", "copy-account-number"), ("Sort Code", "copy-sort-code")]:
            before = len(called(port, "host.clipboard.write"))
            click(port, f"Generate and Copy {title}")
            assert len(called(port, "host.clipboard.write")) == before + 1 and shapes[command](copied(port)), title
        port.effects["host.clipboard.write"] = False
        port.open("copy-iban", error="could not write to clipboard")
        click(port, "Remove This Item")
        assert called(port, "host.tray.remove")
    with drive(data, "fake-financial-data", Site({}), effects=TRAY) as port:
        port.request("background.activate", key="menu-bar-commands", data={})
        pump(port, 1)
        assert "Generate and Copy IBAN" in entries(port)


# --- HideMail ---------------------------------------------------------------------------------

MAIL = {"api_key": "hidemail-secret-key"}
MAIL_SECRETS = [MAIL["api_key"]]


def hidemail(host="hidemail.app"):
    row = lambda name, active=True, note="": {"email": f"{name}@hidemail.example", "note": note, "is_active": active, "total_forwarded": 3, "total_blocked": 1, "created_at": "2026-01-05 12:00:00", "updated_at": "2026-01-05 12:00:00"}
    rows = [row("alpha", note="Кафе Мост 😀"), row("beta", False)] + [row(f"n{n:03}") for n in range(120)]
    site = Site({})
    site.rows, site.full = rows, False

    def create(query, body, headers):
        if site.full:
            return 402, {"message": "Your plan has no aliases left", "messageLink": f"https://{host}/billing"}
        return {"email": "new@hidemail.example"}

    def listing(query, body, headers):
        start = (int(query["page[number]"]) - 1) * int(query["page[size]"])
        return {"data": rows[start:start + int(query["page[size]"])], "total": len(rows)}

    def set_active(on):
        def answer(query, body, headers):
            next(r for r in rows if r["email"] == body["email"])["is_active"] = on
            return 200, ""
        return answer

    def save(query, body, headers):
        if "bad" in body["note"]:
            return 422, {"message": "This note is not allowed"}
        next(r for r in rows if r["email"] == body["email"])["note"] = body["note"]
        return {"success": True}

    def guarded(answer):
        return lambda query, body, headers: answer(query, body, headers) if headers.get("authorization") == "Bearer hidemail-secret-key" else (401, {"message": "Unauthenticated."})
    table = {"POST email/create": create, "GET aliases": listing, "POST active-aliases": set_active(True), "DELETE delete-aliases": set_active(False), "PATCH aliases": save}
    site.table = {key.replace(" ", f" {host}/api/v1/"): guarded(answer) for key, answer in table.items()}
    return site


def test_hide_mail_create(data):
    site = hidemail()
    with drive(data, "hide-mail", site, MAIL_SECRETS) as port:
        port.open("index", error="Set Up HideMail")
        assert opened(port) == ["https://hidemail.app/user/api-tokens"] and called(port, "host.settings.open") and not site.calls
        _, reply = port.open("index", preferences=MAIL, arguments={"note": " Кафе\nМост "})
        assert notice(reply) == "Copied new@hidemail.example" and copied(port) == "new@hidemail.example"
        assert [call[2] for call in site.sent("POST")] == [{"description": "Кафе Мост (Tezbar)"}]
        site.full = True
        port.open("index", preferences=MAIL, error="no aliases left")
        assert opened(port)[-1] == "https://hidemail.app/billing"
        port.open("index", preferences={"api_key": "wrong"}, error="API Key Not Accepted")
        session, view = port.open("create", preferences=MAIL)
        view = press(port, session, view, "Create Email Alias", note="Shop")
        assert "HideMail Says: Your plan has no aliases left" in notice(view) and filled(view) == {"note": "Shop"}
        site.full, before = False, len(site.sent("POST"))
        view = press_twice(port, session, view, "Create Email Alias", note="")
        assert "Copied new@hidemail.example" in notice(view) and len(site.sent("POST")) == before + 1 and site.calls[-1][2] == {"description": "Tezbar"}
        site.down = (503, "down")
        session, view = port.open("create", preferences=MAIL)
        view = press(port, session, view, "Create Email Alias", note="x")
        assert "Not Sure It Worked" in notice(view) and len(site.sent("POST")) == before + 2, "a change is never repeated"
        assert "Set Up HideMail" in says(port.open("create")[1])


def test_hide_mail_list(data):
    site = hidemail()
    with drive(data, "hide-mail", site, MAIL_SECRETS) as port:
        session, view = fails_then_recovers(port, site, "list-emails", preferences=MAIL)
        assert len(titles(view)) == 100 and view["root"]["props"]["pagination"]["hasMore"] and item(view, "alpha@hidemail.example")["subtitle"] == "Кафе Мост 😀"
        view = port.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        assert len(titles(view)) == 122
        press(port, session, view, "Copy Address", "alpha@hidemail.example")
        assert copied(port) == "alpha@hidemail.example"
        view = choose(port, session, view, "Inactive")
        assert titles(view) == ["beta@hidemail.example"]
        view = press(port, session, view, "Activate")
        assert "Alias Activated" in notice(view) and site.rows[1]["is_active"] and "No Aliases Found" in says(view)
        view = choose(port, session, view, "Active")
        view = press(port, session, view, "Deactivate", "alpha@hidemail.example")
        assert "Alias Deactivated" in notice(view) and not site.rows[0]["is_active"]
        session, view = port.open("list-emails", preferences=MAIL)
        assert "alpha@hidemail.example" not in titles(view), "the filter is remembered"
        view = press(port, session, view, "Show Details", "beta@hidemail.example")
        assert facts(view, "beta@hidemail.example")["Forwarded"] == "3" and tags(view, "beta@hidemail.example")["Status"] == ["Active"]
        form = press(port, session, view, "Edit Note", "beta@hidemail.example")
        form = press(port, session, form, "Save Note", note="я" * 256)
        assert errors(form) == {"note"} and not site.sent("PATCH")
        form = press(port, session, form, "Save Note", note="bad note")
        assert "This note is not allowed" in notice(form) and filled(form) == {"note": "bad note"}
        view = press(port, session, form, "Save Note", note="Новая 😀")
        assert "Note Saved" in notice(view) and facts(view, "beta@hidemail.example")["Note"] == "Новая 😀"
        press(port, session, view, "Open Dashboard")
        assert opened(port)[-1] == "https://hidemail.app/dashboard"
        assert "API Key Not Accepted" in says(port.open("list-emails", preferences={"api_key": "wrong"})[1])
        assert "Check the Host" in says(port.open("list-emails", preferences={**MAIL, "host": "a b"})[1])
    own = hidemail("mail.example.org")
    with drive(data, "hide-mail", own, MAIL_SECRETS) as port:
        assert titles(port.open("list-emails", preferences={**MAIL, "host": "http://mail.example.org/"})[1])


# --- Shell Alias ------------------------------------------------------------------------------

ZSHRC = b"# mine\r\nexport A=1\n\xff\xfe raw\nalias keep='x'"
LOADER = b"\nsource ~/.raycast_shell_aliases\n"


@contextmanager
def shell(data, shell="/bin/zsh"):
    """The extension with a home folder made for the test."""
    home = data / "home"
    home.mkdir(exist_ok=True)
    with drive(data, "shell-alias", Site({}), effects={"host.clipboard.pasteText": True}, env={"TEZBAR_W17_HOME": str(home), "SHELL": shell}) as port:
        port.rc, port.file = home / ".zshrc", home / ".raycast_shell_aliases"
        yield port


def test_shell_alias_setup_and_create(data):
    with shell(data) as port:
        port.rc.write_bytes(ZSHRC)
        session, view = port.open("alias")
        assert "source ~/.raycast_shell_aliases" in says(view) and port.rc.read_bytes() == ZSHRC, "looking changes nothing"
        view = press_twice(port, session, view, "Add the Line to .zshrc")
        assert port.rc.read_bytes() == ZSHRC + LOADER and "No Aliases Found" in says(view) and not port.file.exists()
        session, view = port.open("create-alias")
        view = press(port, session, view, "Create Alias", name="Bad Name", command=" ")
        assert errors(view) == {"name", "command"} and filled(view)["name"] == "Bad Name" and not port.file.exists()
        view = press_twice(port, session, view, "Create Alias", name="say", command="echo \"привет 😀\" $HOME `date` \\n")
        assert "Alias Created" in notice(view) and port.file.read_bytes() == "alias say=\"echo \\\"привет 😀\\\" \\$HOME \\`date\\` \\\\n\"\n".encode()
        view = press(port, session, view, "Create Alias", name="say", command="ls")
        assert errors(view) == {"name"} and "already exists" in notice(view)
        view = press(port, session, view, "Create Alias", name="ll", command="ls -l")
        assert [row["title"] for row in items(port.open("alias")[1])] == ["echo \"привет 😀\" $HOME `date` \\n", "ls -l"]
        assert port.rc.read_bytes() == ZSHRC + LOADER and sorted(f.name for f in port.rc.parent.iterdir()) == [".raycast_shell_aliases", ".zshrc"]


def test_shell_alias_list(data):
    with shell(data) as port:
        port.rc.write_bytes(LOADER)
        other = b"# by hand\r\nexport B=2\nalias odd='kept'\n\xff\n"
        port.file.write_bytes(other + b'alias ll="ls -l"\nalias gs="git status"')
        session, view = port.open("alias")
        assert titles(view) == ["ls -l", "git status"] and extras(item(view, "ls -l")) == ["ll"] and item(view, "ls -l")["keywords"] == ["ll"]
        press(port, session, view, "Paste Alias", "git status")
        assert called(port, "host.clipboard.pasteText") == [{"text": "gs "}]
        press(port, session, view, "Copy Command", "git status")
        assert copied(port) == "git status"
        form = press(port, session, view, "Edit Alias", "ls -l")
        assert filled(form) == {"name": "ll", "command": "ls -l"}
        form = press(port, session, form, "Save Alias", name="gs", command="ls -l")
        assert errors(form) == {"name"}
        view = press(port, session, form, "Save Alias", name="la", command="ls -la")
        assert "Alias Saved" in notice(view) and port.file.read_bytes() == other + b'alias la="ls -la"\nalias gs="git status"'
        port.say["response"] = 0
        view = press(port, session, view, "Delete Alias", "ls -la")
        assert "“la”" in asked(port)[-1]["message"] and len(titles(view)) == 2
        port.say["response"] = 1
        view = press_twice(port, session, view, "Delete Alias", "ls -la")
        assert "Alias Deleted" in notice(view) and len(asked(port)) == 2 and port.file.read_bytes() == other + b'alias gs="git status"'
        # Someone else changed the file meanwhile.
        session, view = port.open("alias")
        port.file.write_bytes(other)
        view = press(port, session, view, "Delete Alias", "git status")
        assert "no longer in the file" in notice(view) and port.file.read_bytes() == other


def test_shell_alias_other_shells(data):
    with shell(data, "/bin/bash") as port:
        session, view = port.open("alias")
        assert "Shell Not Supported" in says(view) and "Shell Not Supported" in says(port.open("create-alias")[1]) and not port.rc.exists()


@windows_only
def test_shell_alias_without_zsh_on_windows(data):
    with shell(data, "") as port:
        session, view = port.open("alias")
        assert "no .zshrc file" in says(view)
        port.rc.write_bytes(b"")
        assert "One Step to Set Up" in says(press(port, session, view, "Refresh"))


# --- Just Breathe -----------------------------------------------------------------------------

def test_just_breathe(data):
    with drive(data, "just-breathe", Site({})) as port:
        spec = port.manifest["commands"][0]
        assert spec["refreshMs"] == 1000
        session, view = port.open("start-breathing")
        first = says(view)
        assert "Breathe in" in first and " 4 " in first and first.count("●") == 1 and "four seconds" in first
        time.sleep(1.1)
        second = says(port.refresh(session))
        assert "Breathe in" in second and second != first, "the dot moves"
        time.sleep(3.1)
        assert "Hold" in says(port.refresh(session))
        assert not port.calls


if __name__ == "__main__":
    run(globals())
