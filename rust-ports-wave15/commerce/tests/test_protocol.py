"""Protocol tests for the commerce lane. Run through tools/verify.py."""
import base64
from contextlib import contextmanager
import hashlib
import hmac
import json
from pathlib import Path
import re
import sys
from urllib.parse import parse_qs

LANE = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(LANE.parent / "tools"), str(LANE / "tests")]
from harness import Port, action, items, run, titles, web  # noqa: E402
import oak  # noqa: E402

BINS = sys.argv[1]
SECRET = "53cre7"
YES = {"response": 1}
NO = {"response": 0}
HOST = {"host.shell.open": True, "host.clipboard.write": True, "host.settings.open": True, "host.dialog.confirm": YES}
MORE = "extension:load-more"
LONG = "Чай \U0001F375 " * 2000


class Site:
    """Answers by "METHOD host/path". `fail` makes every request fail."""

    def __init__(self, routes):
        self.routes, self.fail = routes, None

    def __call__(self, method, host, path, query, headers, body):
        headers = {k.lower(): v for k, v in headers.items()}
        if self.fail:
            return self.fail
        answer = self.routes.get(f"{method} {host}{path}")
        if callable(answer):
            answer = answer({k: v[0] for k, v in parse_qs(query).items()}, headers, body)
        if answer is None:
            return 404, {"message": "no such thing"}
        return answer if isinstance(answer, tuple) else (200, answer)


@contextmanager
def app(slug, data, routes=None, **effects):
    """A running extension with its site: yields (port, site, requests seen)."""
    site = routes if isinstance(routes, Site) else Site(routes or {})
    effects = {**HOST, **{f"host.{name.replace('_', '.')}": value for name, value in effects.items()}}
    with web(site) as (origin, seen), Port(BINS, LANE, slug, data, effects, origin) as port:
        yield port, site, seen


def shown(view):
    return json.dumps(view["root"], ensure_ascii=False)


def row(view, title, kind="List.Item"):
    return next(i for i in items(view, kind) if i["title"] == title)


def notice(reply):
    return " ".join(e["title"] for e in reply.get("effects") or [])


def chooser(view):
    return view["root"]["props"]["searchBarAccessory"]["props"]


def key_of(call):
    return next(v for k, v in call[4].items() if k.lower() == "authorization")


def called(port, name):
    return [params for method, params in port.calls if method == f"host.{name}"]


def sent(seen, method):
    return [call for call in seen if call[0] == method]


def fields(view):
    return {n["id"]: n for kind in ("TextField", "TextArea", "PasswordField", "Dropdown", "TagPicker", "FilePicker", "Checkbox") for n in items(view, f"Form.{kind}")}


def says(view):
    """The title of an empty list or the text of a page."""
    empty = items(view, "List.EmptyView") + items(view, "Grid.EmptyView")
    return empty[0]["title"] + " " + (empty[0].get("description") or "") if empty else view["root"]["props"].get("markdown", "")


def kept_private(data, *views):
    for view in views:
        assert SECRET not in json.dumps(view), "a secret is shown"
    for file in Path(data).rglob("*"):
        if file.is_file():
            assert SECRET.encode() not in file.read_bytes(), f"{file.name} holds a secret"


def recovers(slug, command, data, routes, expected, preferences=None, before=None):
    """Every kind of failure gives a readable screen, and Refresh brings the content back."""
    with app(slug, data, routes) as (port, site, _):
        if before:
            before(port)
        failures = [(401, {"message": "bad"}), (429, {}), (500, "oops"), (503, ""), (200, "<html>not json")]
        for fail in failures:
            site.fail = fail
            session, view = port.open(command, preferences=preferences)
            text = says(view)
            assert len(text) > 20 and expected not in shown(view), (fail, text)
            site.fail = None
            view = port.act(session, action(view, "Refresh"))
            assert expected in shown(view), (fail, shown(view)[:500])
            port.dispose(session)
        kept_private(data, view)
        session, view = port.open(command, preferences=preferences)
        site.fail = (500, "")
        view = port.act(session, action(view, "Refresh"))
        assert expected not in shown(view)
        site.fail = None
        assert expected in shown(port.act(session, action(view, "Refresh")))


def needs_key(slug, commands, data):
    with app(slug, data) as (port, _, seen):
        for command in commands:
            session, view = port.open(command, preferences={})
            port.act(session, action(view, "Open Settings"))
        assert len(called(port, "settings.open")) == len(commands)
        assert seen == []


# Paperform

FORMS = "GET api.paperform.co/v1/forms"
PAPER = {"apiKey": SECRET}


def paper_forms(count=2):
    return [{"id": f"f{n}", "title": f"Форма {n} \U0001F600", "slug": f"form-{n}", "url": f"https://form-{n}.paperform.co", "submission_count": n,
             "created_at": f"2024-01-{n % 27 + 1:02}", "disabled": False} for n in range(count)]


def test_paperform_forms_and_submissions(data):
    seen_forms = lambda q, h, b: {"results": {"forms": [f for f in paper_forms() if q.get("search", "") in f["slug"]], "has_more": False, "total": 2}}
    routes = {
        FORMS: seen_forms,
        "GET api.paperform.co/v1/forms/form-1/submissions": {"results": {"submissions": [{"id": "s1", "created_at": "2024-05-01 10:00:00", "data": {"k": "Айгуль", "e": "a@example.com"}}], "has_more": False}},
        "GET api.paperform.co/v1/forms/form-1/fields": {"results": {"fields": [{"key": "k", "title": "Full name"}, {"key": "e", "title": "Email", "type": "email"}]}},
    }
    with app("paperform", data, routes) as (port, _, seen):
        session, view = port.open("list-paperforms", preferences=PAPER)
        assert titles(view) == ["Форма 1 \U0001F600", "Форма 0 \U0001F600"]
        assert key_of(seen[0]) == f"Bearer {SECRET}"
        view = port.act(session, action(view, "Pin Form", row(view, "Форма 0 \U0001F600")))
        assert titles(view)[0] == "Форма 0 \U0001F600"
        assert not any(a["title"] == "Disable Submissions" for a in view["actions"])
        port.act(session, action(view, "View Form", items(view)[0]))
        port.act(session, action(view, "Copy Form URL", items(view)[0]))
        assert called(port, "shell.open")[-1] == {"target": "https://form-0.paperform.co/"} or called(port, "shell.open")[-1] == {"target": "https://form-0.paperform.co"}
        view = port.search(session, "form-1")
        assert titles(view) == ["Форма 1 \U0001F600"]
        view = port.act(session, action(view, "Open Submissions", items(view)[0]))
        assert titles(view) == ["Айгуль <a@example.com>"] and "Full name" in shown(view)
        view = port.act(session, action(view, "View Full Details", items(view)[0]))
        assert view["root"]["type"] == "Detail"
        view = port.act(session, view["root"]["props"]["backActionId"])
        assert titles(view) == ["Айгуль <a@example.com>"]
        # Text typed on the screen above also filters the one below, as the search field shows it.
        page = port.act(session, action(view, "View Full Details"))
        page = port.search(session, "nobody")
        assert "No Matches" in says(port.act(session, page["root"]["props"]["backActionId"]))
        assert port.search(session, LONG)["root"]["type"] == "List"
    with app("paperform", data, routes) as (port, *_):
        assert titles(port.open("list-paperforms", preferences=PAPER)[1])[0] == "Форма 0 \U0001F600"


def test_paperform_switches_a_form_once(data):
    state = {"disabled": False}

    def change(q, h, body):
        state.update(json.loads(body))
        return {}

    routes = {FORMS: lambda *_: {"forms": [{"id": "f1", "title": "A", "slug": "a", **state}]}, "PUT api.paperform.co/v1/forms/f1": change}
    answers = [NO, YES]
    with app("paperform", data, routes, dialog_confirm=lambda _: answers.pop(0)) as (port, _, seen):
        session, view = port.open("list-paperforms", preferences={**PAPER, "businessApi": True})
        port.act(session, action(view, "Disable Submissions"))
        assert not sent(seen, "PUT")
        view = port.act(session, action(view, "Disable Submissions"))
        assert len(sent(seen, "PUT")) == 1 and state == {"disabled": True}
        assert "Submissions Disabled" in notice(view) and action(view, "Enable Submissions")


def test_paperform_pages_and_recovers(data):
    routes = {FORMS: lambda q, h, b: {"forms": paper_forms(150)[int(q["skip"]):int(q["skip"]) + 100]}}
    with app("paperform", data / "a", routes) as (port, *_):
        session, view = port.open("list-paperforms", preferences=PAPER)
        assert len(items(view)) == 100 and view["root"]["props"]["pagination"]
        view = port.request("session.call", sessionId=session, operation=MORE, payload={})
        assert len(items(view)) == 150 and "pagination" not in view["root"]["props"]
    recovers("paperform", "list-paperforms", data / "b", {FORMS: {"forms": paper_forms()}}, "Форма 1", PAPER)
    needs_key("paperform", ["list-paperforms"], data / "c")


# Shopify

STORE = {"storeUrl": "https://shop.example"}
TEA = {"id": 1, "title": "Чай &amp; \U0001F375", "handle": "tea", "vendor": "V", "product_type": "Drink", "tags": ["green"], "body_html": "<p>Good <b>tea</b></p><script>bad()</script>",
       "images": [{"src": "https://cdn.example/1.png"}, {"src": "https://cdn.example/2.png"}], "variants": [{"id": 11, "title": "S", "price": "5.00", "available": True}, {"id": 12, "title": "M", "price": "7.00", "available": False}]}


def shop():
    found = {"products": [{"id": 1, "title": "Чай", "handle": "tea", "price": "5.00", "available": True, "url": "/products/tea?_pos=1"}],
             "pages": [{"title": "About", "handle": "about", "body": "<p>Us</p>", "url": "/pages/about"}], "collections": [], "articles": [{"title": "News", "handle": "blog/news", "author": "Ann", "url": "/blogs/blog/news"}]}
    return {
        "GET shop.example/meta.json": {"currency": "EUR"},
        "GET shop.example/collections.json": {"collections": [{"handle": "hot", "title": "Hot Drinks"}]},
        "GET shop.example/products.json": {"products": [TEA]},
        "GET shop.example/collections/hot/products.json": {"products": [{**TEA, "id": 2, "title": "Cocoa"}]},
        "GET shop.example/products/tea.json": {"product": TEA},
        "GET shop.example/products/tea.js": {"variants": [{"id": 11, "price": 450, "available": False}]},
        "GET shop.example/recommendations/products.json": {"products": [{"id": 3, "title": "Cup", "handle": "cup", "price": 1250, "available": True}]},
        "GET shop.example/search/suggest.json": lambda q, h, b: {"resources": {"results": found if q["q"] == "hot" else {}}},
    }


def test_shopify_browse_shop(data):
    with app("shopify-shop", data, shop()) as (port, _, seen):
        session, view = port.open("browse-shop", preferences=STORE)
        product = row(view, "Чай & \U0001F375", "Grid.Item")
        assert product["content"] == "https://cdn.example/1.png" and "€5.00" in product["subtitle"]
        detail = port.act(session, action(view, "Open Product Details", product))
        text = shown(detail)
        assert "Good **tea**" in text and "bad()" not in text and "€4.50" in text and "Sold Out" in text
        port.act(session, action(detail, "Open Checkout: S"))
        assert called(port, "shell.open")[-1]["target"] == "https://shop.example/cart/11:1"
        detail = port.act(session, action(detail, "Next Image"))
        assert "cdn.example/2.png" in detail["root"]["props"]["markdown"]
        near = port.act(session, action(detail, "View Recommendations"))
        assert titles(near) == ["Cup"] and "€12.50" in shown(near)
        back = port.act(session, near["root"]["props"]["backActionId"])
        view = port.act(session, back["root"]["props"]["backActionId"])
        view = port.act(session, chooser(view)["actionId"], value="hot")
        assert titles(view, "Grid.Item") == ["Cocoa"]
        view = port.search(session, "hot")
        assert titles(view, "Grid.Item") == ["Чай"]
        assert "No Products" in says(port.search(session, "\U0001F600 & ничего"))
        assert port.search(session, LONG)["root"]["type"] == "Grid"
    with app("shopify-shop", data, shop()) as (port, *_):
        assert titles(port.open("browse-shop", preferences=STORE)[1], "Grid.Item") == ["Cocoa"]


def test_shopify_search(data):
    with app("shopify-shop", data, shop()) as (port, _, seen):
        session, view = port.open("search", preferences=STORE)
        assert "Search the Store" in says(view) and not seen
        view = port.search(session, "hot")
        assert titles(view) == ["Чай", "About", "Hot Drinks", "News"] and "By Ann" in shown(view)
        port.act(session, action(view, "Open in Browser", row(view, "Чай")))
        port.act(session, action(view, "Copy Page URL", row(view, "About")))
        assert called(port, "shell.open")[-1]["target"] == "https://shop.example/products/tea"
        assert called(port, "clipboard.write")[-1]["text"] == "https://shop.example/pages/about"
        assert "Nothing Found" in says(port.search(session, "\U0001F600\U0001F600"))


def test_shopify_failures(data):
    recovers("shopify-shop", "browse-shop", data / "a", shop(), "Чай", STORE)
    with app("shopify-shop", data / "b") as (port, *_):
        session, view = port.open("browse-shop")
        assert "Public Catalog" in says(view)
        port.act(session, action(view, "Open Settings"))
        assert "Store Address" in says(port.open("browse-shop", preferences={"storeUrl": "ftp://x"})[1])


# WooCommerce

WOO = "woo.example/wp-json/wc/v3"


def woo():
    order = {"id": 7, "status": "processing", "total": "1234.5", "currency_symbol": "&euro;", "billing": {"first_name": "Айгуль", "last_name": "Ким", "email": "a@example.com"}, "date_created_gmt": "2024-05-01T10:00:00"}
    return {
        f"GET {WOO}/system_status": {"settings": {"currency_symbol": "&#8376;", "thousand_separator": " ", "decimal_separator": ",", "number_of_decimals": 2}},
        f"GET {WOO}/orders": lambda q, h, b: (200, [{**order, "id": n} for n in range(20 * int(q["page"]) - 13, 20 * int(q["page"]) + 7)] if "search" not in q else [], {"X-WP-TotalPages": "2"}),
        f"GET {WOO}/customers": [{"id": 3, "first_name": "", "last_name": "", "username": "bob", "email": "bob@example.com", "role": "customer"}],
        f"GET {WOO}/products": [{"id": 5, "name": "Tea &amp; Cup", "sku": "T1", "price": "10", "stock_status": "instock"}],
    }


def add_woo(port, **values):
    session, view = port.open("manage-stores")
    view = port.act(session, action(view, "Add Store"))
    form = {"name": "Лавка", "storeUrl": "https://woo.example/", "consumerKey": f"ck_{SECRET}", "consumerSecret": f"cs_{SECRET}", "favourite": False, "local": False, **values}
    return session, port.act(session, action(view, "Add Store"), **form)


def test_woocommerce_orders_customers_products(data):
    with app("woocommerce-quicker", data, woo()) as (port, _, seen):
        for command in ("woocommerce-orders", "woocommerce-customers", "woocommerce-products"):
            session, view = port.open(command)
            assert "Add a Store First" in says(view)
        session, view = add_woo(port)
        assert "Лавка" in titles(view) and "Store Added" in notice(view)
        assert base64.b64decode(key_of(seen[-1]).split()[1]) == f"ck_{SECRET}:cs_{SECRET}".encode()
        kept_private(data, view)
        session, view = port.open("woocommerce-orders")
        assert titles(view)[0] == "#7 Айгуль Ким" and "€ 1 234,50" in shown(view)
        port.act(session, action(view, "Open in WooCommerce"))
        assert called(port, "shell.open")[-1]["target"] == "https://woo.example/wp-admin/post.php?post=7&action=edit"
        view = port.request("session.call", sessionId=session, operation=MORE, payload={})
        assert len(items(view)) == 40 and "pagination" not in view["root"]["props"]
        view = port.act(session, chooser(view)["actionId"], value="on-hold")
        assert "status=on-hold" in seen[-1][3]
        assert "No Orders" in says(port.search(session, "Чай \U0001F600"))
        _, view = port.open("woocommerce-customers")
        assert titles(view) == ["bob"] and "role=all" in seen[-1][3]
        _, view = port.open("woocommerce-products")
        assert titles(view) == ["Tea & Cup"] and "₸ 10,00" in shown(view)


def test_woocommerce_manage_stores(data):
    answers = [NO, YES]
    with app("woocommerce-quicker", data, woo(), dialog_confirm=lambda _: answers.pop(0)) as (port, site, seen):
        session, view = add_woo(port, name="", storeUrl="http://woo.example", consumerKey="")
        assert {name for name, field in fields(view).items() if field.get("error")} == {"name", "storeUrl", "consumerKey"} and not seen
        assert SECRET not in shown(view)
        site.fail = (401, {"message": "no"})
        session, view = add_woo(port)
        assert "Not Saved" in notice(view) and fields(view)["name"]["defaultValue"] == "Лавка"
        site.fail = None
        session, view = add_woo(port)
        view = port.act(session, action(view, "Edit Store", row(view, "Лавка")))
        # A new address never gets the saved keys.
        view = port.act(session, action(view, "Save Store"), name="Two", storeUrl="https://other.example", consumerKey="", consumerSecret="")
        assert fields(view)["consumerKey"]["error"] and not [c for c in seen if c[1] == "other.example"]
        view = port.act(session, action(view, "Save Store"), name="Two", storeUrl="https://woo.example", consumerKey="", consumerSecret="")
        view = port.act(session, action(view, "Add to Favorites", row(view, "Two")))
        assert "Favorite" in shown(view)
        port.act(session, action(view, "Delete Store"))
        view = port.act(session, action(view, "Delete Store"))
        assert titles(view) == ["Add New Store"]


def test_woocommerce_two_stores_and_failures(data):
    with app("woocommerce-quicker", data / "a", {**woo(), **{k.replace("woo.example", "two.example"): v for k, v in woo().items()}}) as (port, *_):
        add_woo(port)
        add_woo(port, name="Second", storeUrl="http://two.example", local=True, favourite=True)
        session, view = port.open("woocommerce-products")
        assert titles(view) == ["Second", "Лавка"] and "Local" in shown(view)
        assert titles(port.act(session, action(view, "Select Store", row(view, "Second")))) == ["Tea & Cup"]
    recovers("woocommerce-quicker", "woocommerce-products", data / "b", woo(), "Tea & Cup", before=add_woo)


# Customer.io

CIO = "api.customer.io/v1"
CIO_KEYS = {"site_id": "s", "workspace_id": "42", "app_api_key": SECRET, "api_key": SECRET}


def customer_io():
    person = {"id": "u1", "cio_id": "c1", "email": "a@example.com", "unsubscribed": False, "attributes": {"first_name": "Айгуль", "plan": "pro|x", "_private": "hidden"}, "timestamps": {"created_at": 1700000000}}
    series = {"metric": {"series": {"sent": [60, 40], "delivered": [90], "human_opened": [45]}}}
    return {
        f"GET {CIO}/campaigns": {"campaigns": [{"id": 1, "name": "Привет", "state": "running", "type": "segment", "created": 1700000000, "tags": ["vip"]}, {"id": 2, "name": "Old", "state": "draft", "type": "event", "created": 1600000000}]},
        f"GET {CIO}/campaigns/1": {"campaign": {"id": 1, "name": "Привет", "state": "running", "type": "segment", "created": 1700000000}},
        f"GET {CIO}/campaigns/1/metrics": series,
        f"POST {CIO}/campaigns/1/actions/pause": {},
        f"GET {CIO}/newsletters": lambda q, h, b: {"newsletters": [{"id": 8, "name": "Second page"}], "next": ""} if q.get("start") == "n2" else {"newsletters": [{"id": 9, "name": "Новости", "sent_at": 1700000000, "type": "email", "created": 1700000000}], "next": "n2"},
        f"GET {CIO}/newsletters/9": {"newsletter": {"id": 9, "name": "Новости", "sent_at": 1700000000, "type": "email"}},
        f"GET {CIO}/newsletters/9/metrics": series,
        f"GET {CIO}/segments": {"segments": [{"id": 5, "name": "Active", "type": "Data Driven", "updated_at": 2}, {"id": 6, "name": "Hand made", "type": "Manual", "state": "draft", "updated_at": 1}]},
        f"GET {CIO}/segments/5": {"segment": {"id": 5, "name": "Active", "type": "Data Driven", "description": "Daily"}},
        f"GET {CIO}/segments/5/used_by": {"used_by": {"campaigns": [1], "sent_newsletters": [9]}},
        f"GET {CIO}/segments/5/customer_count": {"count": 1234},
        f"GET {CIO}/customers": lambda q, h, b: {"results": [person] if q["email"] == "a@example.com" else []},
        f"GET {CIO}/customers/u1/attributes": {"customer": person},
        f"GET {CIO}/customers/u1/segments": {"segments": [{"id": 5, "name": "Active"}]},
        f"GET {CIO}/customers/u1/messages": {"messages": [{"id": "m", "type": "email", "subject": "Hi *you*", "created": 1700000000}]},
    }


def test_customer_io_campaigns(data):
    answers = [NO, YES]
    with app("customer-io", data, customer_io(), dialog_confirm=lambda _: answers.pop(0)) as (port, _, seen):
        session, view = port.open("campaign-list", preferences=CIO_KEYS)
        assert titles(view) == ["Привет", "Old"] and key_of(seen[0]) == f"Bearer {SECRET}"
        only = port.act(session, chooser(view)["actionId"], value="event")
        assert titles(only) == ["Old"]
        view = port.act(session, chooser(only)["actionId"], value="all")
        port.act(session, action(view, "Pause Campaign", row(view, "Привет")))
        assert not sent(seen, "POST")
        view = port.act(session, action(view, "Pause Campaign", row(view, "Привет")))
        assert [c[2] for c in sent(seen, "POST")] == ["/v1/campaigns/1/actions/pause"] and "Paused" in notice(view)
        view = port.act(session, action(view, "Open Details", row(view, "Привет")))
        assert "| Delivered | 90 | 90% |" in says(view) and "| Opened | 45 | 50% |" in says(view)
        view = port.act(session, action(view, "Last 12 months"))
        assert "Last 12 months" in says(view) and "res=months" in seen[-1][3]
        port.act(session, action(view, "Open in Customer.io"))
        assert called(port, "shell.open")[-1]["target"] == "https://fly.customer.io/workspaces/42/journeys/campaigns/1/overview"


def test_customer_io_broadcasts(data):
    with app("customer-io", data, customer_io()) as (port, site, seen):
        session, view = port.open("broadcast-list", preferences=CIO_KEYS)
        assert titles(view) == ["Новости"]
        view = port.request("session.call", sessionId=session, operation=MORE, payload={})
        assert titles(view) == ["Новости", "Second page"]
        # Another broadcast with the same id must stay untouched.
        site.routes[f"GET {CIO}/broadcasts/9"] = {"broadcast": {"id": 9, "name": "Something else"}}
        site.routes[f"POST {CIO}/broadcasts/9/actions/pause"] = {}
        reply = port.act(session, action(view, "Pause Broadcast", row(view, "Новости")))
        assert "Not Possible Here" in notice(reply) and not sent(seen, "POST")
        view = port.act(session, action(reply, "Open Details", row(reply, "Новости")))
        assert "last 45 days" in says(view) and "| Sent | 100 |" in says(view)


def test_customer_io_segments(data):
    with app("customer-io", data, customer_io()) as (port, *_):
        session, view = port.open("segment-list", preferences=CIO_KEYS)
        assert titles(view) == ["Active", "Hand made"]
        manual = port.act(session, chooser(view)["actionId"], value="manual")
        assert titles(manual) == ["Hand made"]
        view = port.act(session, chooser(manual)["actionId"], value="all")
        view = port.act(session, action(view, "View Details", row(view, "Active")))
        assert "Привет" in says(view) and "Новости" in says(view) and "1234" in shown(view)


def test_customer_io_customer_search(data):
    with app("customer-io", data, customer_io()) as (port, _, seen):
        session, view = port.open("customer-search", preferences=CIO_KEYS)
        assert "Find a Person" in says(view)
        port.search(session, "ab")
        assert not seen
        view = port.search(session, "a@example.com")
        assert titles(view) == ["a@example.com"]
        page = port.act(session, action(view, "View Profile"))
        text = shown(page)
        assert "Айгуль" in text and "Active" in text and "hidden" not in text and r"Hi \*you\*" in says(page)
        port.act(session, action(page, "Copy Email"))
        assert called(port, "clipboard.write")[-1]["text"] == "a@example.com"
        port.act(session, page["root"]["props"]["backActionId"])
        assert titles(port.search(session, "u1x")) == [] and titles(port.search(session, "u1/../x")) == []
        assert "Nobody Found" in says(port.search(session, LONG))


def test_customer_io_failures(data):
    recovers("customer-io", "campaign-list", data / "a", customer_io(), "Привет", CIO_KEYS)
    needs_key("customer-io", ["campaign-list", "broadcast-list", "segment-list", "customer-search"], data / "b")


# DocuSeal

DOCS = {"instance_url": "https://sign.example", "api_key": SECRET}


def docuseal():
    submissions = [{"id": 1, "status": "completed", "submitters": [{"email": "a@example.com"}], "archived_at": None}, {"id": 2, "name": "Старый", "status": "pending", "submitters": [], "archived_at": "2024-05-01"}]

    def delete(number):
        def answer(q, h, b):
            entry = next(s for s in submissions if s["id"] == number)
            submissions.remove(entry) if q.get("permanently") == "true" else entry.update(archived_at="2024-06-01")
            return {"id": number}
        return answer

    page = lambda q: {"data": [{"id": 20, "name": "Second"}], "pagination": {"next": None}} if q.get("after") == "10" else {
        "data": [{"id": 10, "name": "Договор \U0001F600", "author": {"first_name": "Ann", "last_name": "Lee"}, "created_at": "2024-05-01T10:00:00Z"}], "pagination": {"next": 10}}
    return {
        "GET sign.example/api/templates": lambda q, h, b: page(q) if h.get("x-auth-token") == SECRET else (401, {}),
        "GET sign.example/api/submissions": lambda q, h, b: {"data": submissions if q["template_id"] == "10" else [], "pagination": {}},
        "DELETE sign.example/api/submissions/1": delete(1), "DELETE sign.example/api/submissions/2": delete(2),
    }


def test_docuseal_search_templates(data):
    answers = [NO, YES, YES]
    with app("docuseal", data, docuseal(), dialog_confirm=lambda _: answers.pop(0)) as (port, _, seen):
        session, view = port.open("search-templates", preferences=DOCS)
        assert titles(view) == ["Договор \U0001F600"] and "Ann Lee" in shown(view)
        view = port.request("session.call", sessionId=session, operation=MORE, payload={})
        assert titles(view) == ["Договор \U0001F600", "Second"]
        assert titles(port.search(session, "ДОГОВОР")) == ["Договор \U0001F600"]
        view = port.search(session, "")
        port.act(session, action(view, "Open in DocuSeal"))
        assert called(port, "shell.open")[-1]["target"] == "https://sign.example/templates/10"
        view = port.act(session, action(view, "Submissions", row(view, "Договор \U0001F600")))
        assert titles(view, "List.Section") == ["Active", "Archived"] and titles(view) == ["a@example.com", "Старый"]
        port.act(session, action(view, "Remove"))
        assert not sent(seen, "DELETE")
        view = port.act(session, action(view, "Remove"))
        assert titles(view) == ["a@example.com"] and sent(seen, "DELETE")[0][3] == "permanently=true"
        view = port.act(session, action(view, "Archive"))
        assert titles(view, "List.Section") == ["Archived"] and len(sent(seen, "DELETE")) == 2
        view = port.act(session, view["root"]["props"]["backActionId"])
        view = port.act(session, action(view, "Submissions", row(view, "Second")) if "Second" in titles(view) else action(view, "Refresh"))


def test_docuseal_failures(data):
    recovers("docuseal", "search-templates", data / "a", docuseal(), "Договор", DOCS)
    needs_key("docuseal", ["search-templates"], data / "b")
    with app("docuseal", data / "c", {"GET api.docuseal.eu/templates": {"data": [], "pagination": {}}}) as (port, *_):
        session, view = port.open("search-templates", preferences={**DOCS, "instance_url": "https://api.docuseal.eu"})
        assert "No Templates" in says(view)
        port.act(session, action(view, "Open DocuSeal"))
        assert called(port, "shell.open")[-1]["target"] == "https://docuseal.eu/"


# PayNow

PAY = "api.paynow.gg/v1/stores/111"


def paynow():
    return {
        f"GET {PAY}/products": [{"id": 900719925474099312, "name": "VIP \U0001F451 Ранг", "slug": "vip", "price": 1999, "allow_subscription": True, "subscription_interval_value": 1, "subscription_interval_scale": "month", "tags": [{"name": "Ranks"}]}],
        f"GET {PAY}/tags": [{"id": "5", "name": "Ranks", "slug": "ranks", "description": "All ranks"}],
        f"GET {PAY}/orders": lambda q, h, b: [{"id": str(n), "pretty_id": f"PN-{n}", "status": "completed", "total_amount_str": "$5.00", "lines": [{"product_name": f"Item {n}", "quantity": 1}], "customer": {"profile": {"name": "Боб"}}} for n in (range(200, 100, -1) if "after" not in q else [100])],
        f"GET {PAY}/webhooks": [{"id": "77", "url": "https://hook.example", "type": "json", "subscribed_to": "a,b", "secret": SECRET}],
        f"GET {PAY}/webhooks/77/history": {"history": [{"id": "e1", "event": "order", "state": "failed", "payload": {"текст": "```"}, "executions": [{"status_code": 500, "started_at": "2024-05-01T10:00:00Z"}]}], "page": 0},
    }


def add_paynow(port, **values):
    session, view = port.open("list-stores")
    view = port.act(session, action(view, "Add Store"))
    return session, port.act(session, action(view, "Add Store"), **{"id": "111", "name": "Магазин", "slug": "shop", "apiKey": SECRET, **values})


def test_paynow_list_stores(data):
    answers = [NO, YES]
    with app("paynow", data, paynow(), dialog_confirm=lambda _: answers.pop(0)) as (port, *_):
        session, view = add_paynow(port, id="../x", apiKey="")
        assert fields(view)["id"]["error"] and fields(view)["apiKey"]["error"]
        session, view = add_paynow(port)
        assert titles(view) == ["Магазин"] and "Current" in shown(view)
        kept_private(data, view)
        session, view = add_paynow(port, id="222", name="Second")
        view = port.act(session, action(view, "Set as Current Store", row(view, "Second")))
        assert "Current" in json.dumps(row(view, "Second"))
        port.act(session, action(view, "Remove Store", row(view, "Second")))
        view = port.act(session, action(view, "Remove Store", row(view, "Second")))
        assert titles(view) == ["Магазин"]


def test_paynow_products_tags_orders_webhooks(data):
    with app("paynow", data, paynow()) as (port, _, seen):
        for command in ("list-products", "list-tags", "list-orders", "list-webhooks"):
            assert "Add a Store First" in says(port.open(command)[1])
        add_paynow(port)
        session, view = port.open("list-products", preferences={"currency": "EUR"})
        assert titles(view) == ["VIP \U0001F451 Ранг"] and "€19.99/month" in shown(view)
        assert key_of(seen[-1]) == f"APIKey {SECRET}"
        port.act(session, action(view, "Open in Dashboard"))
        assert called(port, "shell.open")[-1]["target"] == "https://dashboard.paynow.gg/products/900719925474099312?s=shop"
        assert "Subscription" in shown(port.act(session, action(view, "View Details")))
        session, view = port.open("list-tags")
        assert titles(view) == ["Ranks"]
        session, view = port.open("list-orders")
        assert len(items(view)) == 100
        view = port.request("session.call", sessionId=session, operation=MORE, payload={})
        assert len(items(view)) == 101 and "after=101" in seen[-1][3]
        assert titles(port.search(session, "боб item 150")) == ["Item 150"] or "Item 150" in shown(port.search(session, "PN-150"))
        session, view = port.open("list-webhooks")
        assert titles(view) == ["https://hook.example"] and SECRET not in json.dumps(view)
        view = port.act(session, action(view, "View Events"))
        assert "Failed" in shown(view)
        view = port.act(session, action(view, "View Event Details"))
        assert "HTTP 500" in shown(view)
        port.act(session, action(view, "Copy Event Payload"))
        assert json.loads(called(port, "clipboard.write")[-1]["text"]) == {"текст": "```"}
        kept_private(data)


def test_paynow_failures(data):
    recovers("paynow", "list-products", data, paynow(), "VIP", before=add_paynow)


# Marble

MARBLE = "api.marblecms.com/v1"
KEY = {"apiKey": SECRET}


def marble():
    post = {"id": "p1", "title": "Привет \U0001F600", "slug": "hello", "description": "d", "content": "# Hi", "status": "published", "featured": False,
            "category": {"id": "c1", "name": "News"}, "tags": [], "authors": [{"id": "a1", "name": "Ann"}]}
    page = lambda name, rows: lambda q, h, b: {name: rows, "pagination": {"nextPage": None}}
    routes = {
        f"GET {MARBLE}/posts": lambda q, h, b: {"posts": [{**post, "id": "p2", "title": "Page two"}] if q["page"] == "2" else [] if q.get("query") == "none" else [post], "pagination": {"nextPage": 2 if q["page"] == "1" else None}},
        f"GET {MARBLE}/posts/p1": {"post": post},
        f"GET {MARBLE}/authors": page("authors", [{"id": "a1", "name": "Ann", "slug": "ann", "bio": "Пишет *всё*", "count": {"posts": 2}, "socials": [{"platform": "x"}]}]),
        f"GET {MARBLE}/categories": page("categories", [{"id": "c1", "name": "News", "slug": "news", "count": {"posts": 1}}]),
        f"GET {MARBLE}/tags": page("tags", [{"id": "t1", "name": "Rust", "slug": "rust"}]),
        f"PATCH {MARBLE}/posts/p1": {"post": post}, f"DELETE {MARBLE}/tags/t1": (204, ""), f"PATCH {MARBLE}/authors/a1": {"author": {}},
        f"DELETE {MARBLE}/categories/c1": (409, {"error": "Category is used by posts"}),
    }
    for path, one in (("posts", "post"), ("authors", "author"), ("categories", "category"), ("tags", "tag")):
        routes[f"POST {MARBLE}/{path}"] = lambda q, h, b, one=one: (201, {one: {"id": "new", **json.loads(b)}})
    return routes


def test_marble_view_posts(data):
    with app("marble", data, marble()) as (port, _, seen):
        session, view = port.open("view-posts", preferences=KEY)
        assert titles(view) == ["Привет \U0001F600"] and key_of(seen[0]) == SECRET
        view = port.request("session.call", sessionId=session, operation=MORE, payload={})
        assert titles(view) == ["Привет \U0001F600", "Page two"]
        port.act(session, chooser(view)["actionId"], value="draft")
        assert "status=draft" in seen[-1][3]
        assert "No Posts" in says(port.search(session, "none"))
        view = port.search(session, "")
        view = port.act(session, action(view, "View Post"))
        assert says(view) == "# Hi" and "Ann" in shown(view)
        form = port.act(session, action(view, "Edit Post"))
        now = {name: field["defaultValue"] for name, field in fields(form).items()}
        assert now["content"] == "# Hi" and now["authors"] == ["a1"] and now["status"] == "published"
        done = port.act(session, action(form, "Update Post"), **{**now, "description": "new"})
        assert json.loads(sent(seen, "PATCH")[0][5]) == {"description": "new"} and "Post Updated" in notice(done)
        assert len(called(port, "dialog.confirm")) == 1


def test_marble_create_post(data):
    answers = [NO, YES]
    with app("marble", data, marble(), dialog_confirm=lambda _: answers.pop(0)) as (port, _, seen):
        session, view = port.open("create-post", preferences=KEY)
        assert fields(view)["categoryId"]["defaultValue"] == "c1"
        view = port.act(session, action(view, "Create Post"), title="Чай", categoryId="c1", status="draft")
        assert {n for n, f in fields(view).items() if f.get("error")} == {"slug", "description", "content", "authors"} and not sent(seen, "POST")
        assert fields(view)["title"]["defaultValue"] == "Чай"
        post = {"title": "My New Post", "description": "d", "content": LONG, "categoryId": "c1", "status": "published", "authors": ["a1"], "tags": [], "featured": True}
        view = port.act(session, action(view, "Create Post"), **post)
        assert not sent(seen, "POST")
        view = port.act(session, action(view, "Create Post"), **post)
        body = json.loads(sent(seen, "POST")[0][5])
        assert len(sent(seen, "POST")) == 1 and body["slug"] == "my-new-post" and body["featured"] is True and body["authors"] == ["a1"]
        assert "Post Created" in says(view)
        assert fields(port.act(session, action(view, "Create Another Post")))["title"]["defaultValue"] == ""


def test_marble_authors_categories_tags(data):
    with app("marble", data, marble()) as (port, _, seen):
        for command, name, count in (("view-authors", "Ann", "2"), ("view-categories", "News", "1 post"), ("view-tags", "Rust", "0 posts")):
            session, view = port.open(command, preferences=KEY)
            assert titles(view) == [name] and count in shown(view), command
        view = port.act(session, action(view, "Delete Tag"))
        assert "Tag Deleted" in notice(view) and [c[2] for c in sent(seen, "DELETE")] == ["/v1/tags/t1"]
        session, view = port.open("view-categories", preferences=KEY)
        reply = port.act(session, action(view, "Delete Category"))
        assert "Category is used by posts" in notice(reply)
        session, view = port.open("view-authors", preferences=KEY)
        assert r"Пишет \*всё\*" in shown(view) or r"Пишет \\*всё\\*" in shown(view)
        form = port.act(session, action(view, "Edit Author"))
        now = {name: field["defaultValue"] for name, field in fields(form).items()}
        port.act(session, action(form, "Update Author"), **{**now, "bio": ""})
        assert json.loads(sent(seen, "PATCH")[0][5]) == {"bio": None}
        for command, one, path in (("create-author", "Author", "authors"), ("create-category", "Category", "categories"), ("create-tag", "Tag", "tags")):
            session, view = port.open(command, preferences=KEY)
            view = port.act(session, action(view, f"Create {one}"), name="", slug="x")
            assert fields(view)["name"]["error"]
            view = port.act(session, action(view, f"Create {one}"), name="Big Tea \U0001F375", slug="")
            method, _, called_path, _, _, body = seen[-1]
            assert (method, called_path) == ("POST", f"/v1/{path}") and json.loads(body) == {"name": "Big Tea \U0001F375", "slug": "big-tea"}
            assert f"{one} Created" in says(view)


def test_marble_failures(data):
    recovers("marble", "view-posts", data / "a", marble(), "Привет", KEY)
    needs_key("marble", ["view-posts", "create-post", "view-authors", "create-author", "view-categories", "create-category", "view-tags", "create-tag"], data / "b")


# Sendy

SENDY = {"sendy_url": "https://mail.example/sendy/", "api_key": SECRET}


def sendy():
    form = lambda body: {k: v[0] for k, v in parse_qs(body.decode()).items()}
    api = "POST mail.example/sendy/api"
    return {
        f"{api}/brands/get-brands.php": lambda q, h, b: {"brand1": {"id": "1", "name": "Бренд"}, "brand2": {"id": "2", "name": "Two"}} if form(b)["api_key"] == SECRET else "Invalid API key",
        f"{api}/lists/get-lists.php": lambda q, h, b: {"list1": {"id": "abc", "name": "Новости"}} if form(b)["brand_id"] == "1" else "No lists found",
        f"{api}/subscribers/active-subscriber-count.php": "42",
        f"{api}/subscribers/subscription-status.php": lambda q, h, b: "Subscribed" if form(b) == {"api_key": SECRET, "list_id": "abc", "email": "a@example.com"} else "Email does not exist in list",
    }


def test_sendy_search_brands(data):
    with app("sendy", data, sendy()) as (port, *_):
        session, view = port.open("search-brands", preferences=SENDY)
        assert titles(view, "Grid.Item") == ["Бренд", "Two"]
        port.act(session, action(view, "Open in Browser"))
        assert called(port, "shell.open")[-1]["target"] == "https://mail.example/sendy/app?i=1"
        lists = port.act(session, action(view, "Search Lists", row(view, "Бренд", "Grid.Item")))
        assert titles(lists) == ["Новости"] and "42 active" in shown(lists)
        view = port.act(session, lists["root"]["props"]["backActionId"])
        view = port.act(session, action(view, "Search Lists", row(view, "Two", "Grid.Item")))
        assert "No Lists" in says(view)


def test_sendy_check_subscriber_status(data):
    with app("sendy", data, sendy()) as (port, *_):
        session, view = port.open("check-subscriber-status", preferences=SENDY)
        assert [i["title"] for i in items(view, "Form.Dropdown.Item")] == ["Бренд · Новости"]
        view = port.act(session, action(view, "Check Subscriber Status"), listId="abc", email="nobody")
        assert fields(view)["email"]["error"]
        view = port.act(session, action(view, "Check Subscriber Status"), listId="abc", email="a@example.com")
        assert "Subscribed" in notice(view) and "a@example.com: Subscribed" in shown(view)
        view = port.act(session, action(view, "Check Subscriber Status"), listId="abc", email="чай@example.com")
        assert "Not in this list" in shown(view)


def test_sendy_failures(data):
    recovers("sendy", "search-brands", data / "a", sendy(), "Бренд", SENDY)
    needs_key("sendy", ["search-brands", "check-subscriber-status"], data / "b")
    with app("sendy", data / "c", sendy()) as (port, *_):
        _, view = port.open("search-brands", preferences={**SENDY, "api_key": "wrong"})
        assert "Rejected the Key" in says(view)


# Subnoto

SUB = {"apiAccessKey": "access-1", "apiSecretKey": SECRET.encode().hex()}


class Enclave(Site):
    """The Subnoto server behind its tunnel."""

    def __init__(self, sizes=(1,)):
        super().__init__({})
        self.sessions, self.bodies, self.sizes = {}, [], sizes

    def __call__(self, method, host, path, query, headers, body):
        if self.fail:
            return self.fail
        headers = {k.lower(): v for k, v in headers.items()}
        assert method == "POST" and host == "enclave.subnoto.com"
        number = headers.get("x-session-id")
        if path == "/tunnel/session":
            if number:
                assert headers["cookie"] == "node=a"
                return 200, self.sessions[number].step(body), {}
            number = f"s{len(self.sessions)}"
            self.sessions[number] = oak.Server()
            return 200, self.sessions[number].step(body), {"X-Session-Id": number, "Set-Cookie": "node=a; Path=/; HttpOnly"}
        if self.sessions.get(number) is None:
            return 401, {"error": {"code": "TUNNEL_SESSION_NOT_FOUND"}}
        self.check(headers, body)
        text = self.sessions[number].open(body)
        self.bodies.append((path, headers.get("x-original-content-type"), text))
        status, answer = self.answer(path, text)
        return status, self.sessions[number].seal(json.dumps(answer).encode()), {"X-Subnoto-Encrypted-Response": "true"}

    def check(self, headers, body):
        digest = "sha-256=:" + base64.b64encode(hashlib.sha256(body).digest()).decode() + ":"
        params = headers["signature-input"].removeprefix("team=")
        assert headers["content-digest"] == digest and 'keyid="access-1"' in params
        base = [("x-timestamp", headers["x-timestamp"]), ("@authority", "enclave.subnoto.com"), ("content-type", headers["content-type"]), ("content-digest", digest), ("content-length", len(body)), ("@signature-params", params)]
        text = "\n".join(f'"{name}": {value}' for name, value in base)
        assert headers["signature"] == "team=:" + base64.b64encode(hmac.digest(SECRET.encode(), text.encode(), "sha256")).decode() + ":"

    def answer(self, path, text):
        if path == "/public/workspace/list":
            return 200, {"workspaces": [{"uuid": "w1", "name": "Работа \U0001F600", "membersCount": 1}, {"uuid": "w2", "name": "Two", "membersCount": 3}]}
        if path == "/public/envelope/list":
            asked = json.loads(text)
            size = 50 if asked["page"] == 1 and "workspaceUuid" not in asked else 1
            return 200, {"envelopes": [{"uuid": f"e{asked['page']}-{n}", "title": f"Договор {asked['page']}-{n}", "status": "signing", "updateDate": 1700000000, "tags": ["hr"], "workspaceUuid": "w1", "metrics": {"signatureCount": 1, "signatureRequiredCount": 2}} for n in range(size)]}
        if path == "/public/envelope/create-from-file":
            return 200, {"envelopeUuid": "new-1"}
        return 404, {"error": {"message": "no route"}}


def test_subnoto_list_workspaces(data):
    with app("subnoto", data, Enclave()) as (port, site, seen):
        session, view = port.open("list-workspaces", preferences=SUB)
        assert titles(view) == ["Работа \U0001F600", "Two"] and "3 members" in shown(view)
        port.act(session, action(view, "Open in Subnoto"))
        assert called(port, "shell.open")[-1]["target"] == "https://app.subnoto.com/envelopes/w1/all"
        view = port.act(session, action(view, "Refresh"))
        assert len(site.sessions) == 1, "the tunnel is reused"
        # The server forgets the session: a new one is opened quietly.
        site.sessions["s0"] = None
        view = port.act(session, action(view, "Refresh"))
        assert titles(view) == ["Работа \U0001F600", "Two"] and len(site.sessions) == 2
        assert not any(b"workspaces" in call[5] for call in seen)


def test_subnoto_list_envelopes(data):
    with app("subnoto", data, Enclave()) as (port, site, _):
        session, view = port.open("list-envelopes", preferences=SUB)
        assert len(items(view)) == 50 and "1/2 signatures" in shown(view)
        view = port.request("session.call", sessionId=session, operation=MORE, payload={})
        assert len(items(view)) == 51 and "pagination" not in view["root"]["props"]
        assert titles(port.search(session, "договор 2-0")) == ["Договор 2-0"]
        view = port.search(session, "")
        port.act(session, action(view, "Open in Subnoto"))
        assert called(port, "shell.open")[-1]["target"] == "https://app.subnoto.com/envelopes/w1/e1-0/edit"
        view = port.act(session, chooser(view)["actionId"], value="w2")
        assert len(items(view)) == 1 and json.loads(site.bodies[-1][2]) == {"page": 1, "workspaceUuid": "w2"}
        _, view = port.open("list-envelopes", preferences=SUB)
        assert chooser(view)["value"] == "w2", "the choice is remembered"


def test_subnoto_upload_document(data):
    paper = data / "Мой договор.pdf"
    data.mkdir(exist_ok=True)
    paper.write_bytes(b"%PDF-1.4 \0\xff\r\n" * 50)
    with app("subnoto", data / "app", Enclave()) as (port, site, _):
        session, view = port.open("upload-document", preferences=SUB)
        assert "secure enclave" in shown(view)
        view = port.act(session, action(view, "Upload Document"), workspace="w2", file=[], title="")
        assert fields(view)["file"]["error"]
        view = port.act(session, action(view, "Upload Document"), workspace="w2", file=[str(data / "notes.txt")], title="")
        assert "PDF" in fields(view)["file"]["error"] and len(site.bodies) == 1
        view = port.act(session, action(view, "Upload Document"), workspace="w2", file=[str(paper)], title="")
        path, mime, body = site.bodies[-1]
        parts = body.split(b"--" + mime.split("boundary=")[1].encode())
        assert path == "/public/envelope/create-from-file" and len(parts) == 5 and len(site.bodies) == 2
        assert parts[1].endswith(b'name="workspaceUuid"\r\n\r\nw2\r\n') and parts[2].endswith("\r\n\r\nМой договор\r\n".encode())
        assert parts[3].endswith(b"\r\n\r\n" + paper.read_bytes() + b"\r\n")
        assert "Document Uploaded" in says(view)
        assert called(port, "shell.open") == [{"target": "https://app.subnoto.com/envelopes/w2/new-1/edit"}]
        view = port.act(session, action(view, "Upload Another Document"))
        assert fields(view)["workspace"]["defaultValue"] == "w2"


def test_subnoto_failures(data):
    recovers("subnoto", "list-workspaces", data / "a", Enclave(), "Работа", SUB)
    needs_key("subnoto", ["upload-document", "list-workspaces", "list-envelopes"], data / "b")
    with app("subnoto", data / "c", Enclave()) as (port, _, seen):
        _, view = port.open("list-workspaces", preferences={**SUB, "apiSecretKey": "not hex"})
        assert "Check Your API Keys" in says(view) and not seen


# Zoho Mail

MAIL = "mail.zoho.eu/api"
BIG = 1709897401612100001


def zoho():
    state = {"token": 0, "status": "0"}
    page = lambda q: [{"messageId": BIG if n == 0 else str(n), "folderId": 5, "subject": f"Тема &amp; {n}", "fromAddress": "Ann &lt;a@example.com&gt;", "size": "2048", "receivedTime": "1700000000000", "status": state["status"]} for n in (range(20) if q["start"] == "1" else [20])]

    def token(q, h, b):
        form = {k: v[0] for k, v in parse_qs(b.decode()).items()}
        if form["client_secret"] != SECRET or form.get("code", "good") != "good":
            return {"error": "invalid_code"}
        state["token"] += 1
        return {"access_token": f"{SECRET}-access{state['token']}", "expires_in": 3600, **({"refresh_token": f"{SECRET}-refresh"} if "code" in form else {})}

    def guarded(answer):
        def check(q, h, b):
            if h.get("authorization") != f"Zoho-oauthtoken {SECRET}-access{state['token']}":
                return 400, {"status": {"code": 400, "description": "Invalid Input"}, "data": {"errorCode": "INVALID_TICKET"}}
            return {"status": {"code": 200}, "data": answer(q, b) if callable(answer) else answer}
        return check

    def mark(q, body):
        body = json.loads(body)
        assert body["messageId"] == [BIG]
        state["status"] = "1" if body["mode"] == "markAsRead" else "0"
        return {}

    routes = {
        f"GET {MAIL}/accounts": guarded([{"accountId": "77", "displayName": "Айгуль", "role": "super_admin", "emailAddress": [{"mailId": "a@example.com", "isPrimary": True}, {"mailId": "b@example.com"}]}]),
        f"GET {MAIL}/accounts/77/folders": guarded([{"folderId": "4", "folderName": "Drafts"}, {"folderId": "5", "folderName": "Inbox", "folderType": "Inbox"}]),
        f"GET {MAIL}/accounts/77/messages/view": guarded(lambda q, b: page(q) if q["folderId"] == "5" else []),
        f"GET {MAIL}/accounts/77/folders/5/messages/{BIG}/content": guarded({"content": "<p>Привет <b>мир</b></p><img src='https://track.example/x.gif'>"}),
        f"PUT {MAIL}/accounts/77/updatemessage": guarded(mark),
        f"GET {MAIL}/organization": guarded({"zoid": 9}),
        f"GET {MAIL}/organization/9/domains": guarded({"domainVO": [{"domainName": "example.com", "verificationStatus": True, "createdTime": 1700000000000}, {"domainName": "пример.рф", "verificationStatus": False}]}),
        "POST accounts.zoho.eu/oauth/v2/token": token, "POST accounts.zoho.eu/oauth/v2/token/revoke": {"status": "success"},
    }
    return routes, state


def zoho_sign_in(port, command="accounts", code="good"):
    session, view = port.open(command)
    assert "Sign In to Zoho" in says(view)
    view = port.act(session, action(view, "Sign In"))
    return session, port.act(session, action(view, "Sign In"), centre="zoho.eu", clientId="1000.X", clientSecret=SECRET, code=code)


def test_zoho_accounts_and_messages(data):
    routes, state = zoho()
    with app("zoho-mail", data, routes) as (port, _, seen):
        session, view = zoho_sign_in(port, code="old")
        assert "Zoho Refused the Sign-In" in notice(view) and fields(view)["clientId"]["defaultValue"] == "1000.X" and SECRET not in shown(view)
        session, view = zoho_sign_in(port)
        assert titles(view) == ["a@example.com", "b@example.com"] and "Signed In" in notice(view)
        kept_private(data, view)
        view = port.act(session, action(view, "Emails"))
        assert len(items(view)) == 20 and "Тема & 0" in shown(view) and chooser(view)["value"] == "5"
        view = port.request("session.call", sessionId=session, operation=MORE, payload={})
        assert len(items(view)) == 21 and "pagination" not in view["root"]["props"]
        view = port.act(session, action(view, "Mark as Read", items(view)[0]))
        assert state["status"] == "1" and len(sent(seen, "PUT")) == 1 and action(view, "Mark as Unread", items(view)[0])
        letter = port.act(session, action(view, "View Email Content", items(view)[0]))
        assert "Привет **мир**" in says(letter) and "track.example" not in shown(letter)
        view = port.act(session, letter["root"]["props"]["backActionId"])
        view = port.act(session, chooser(view)["actionId"], value="4")
        assert "No Messages" in says(view)


def test_zoho_domains_and_expired_tokens(data):
    routes, state = zoho()
    answers = [NO, YES]
    with app("zoho-mail", data, routes, dialog_confirm=lambda _: answers.pop(0)) as (port, _, seen):
        session, view = zoho_sign_in(port, "domains")
        assert titles(view) == ["example.com", "пример.рф"] and "Not Verified" in shown(view)
        state["token"] += 1  # The server no longer knows the token that is in use.
        before = state["token"]
        view = port.act(session, action(view, "Refresh"))
        assert titles(view) == ["example.com", "пример.рф"] and state["token"] == before + 1
        port.act(session, action(view, "Sign Out"))
        assert list(data.rglob("*.protected"))
        view = port.act(session, action(view, "Sign Out"))
        assert "Sign In to Zoho" in says(view) and "Signed Out" in notice(view)
        assert [c[2] for c in sent(seen, "POST")][-1].endswith("/revoke") and not list(data.rglob("*.protected"))


def test_zoho_failures(data):
    routes, _ = zoho()
    recovers("zoho-mail", "accounts", data, routes, "a@example.com", before=zoho_sign_in)


# All

def test_manifests_name_what_is_used(_):
    for path in LANE.glob("*/extension.json"):
        manifest = json.loads(path.read_text(encoding="utf-8"))
        source = (LANE / "src" / (manifest["slug"].replace("-", "_") + ".rs")).read_text(encoding="utf-8")
        assert ("dialog.confirm" in manifest["capabilities"]) == ("kit::confirm(" in source), path
        assert not re.search(r"raycast", " ".join(c["description"] for c in manifest["commands"]), re.I)


if __name__ == "__main__":
    run(globals())
