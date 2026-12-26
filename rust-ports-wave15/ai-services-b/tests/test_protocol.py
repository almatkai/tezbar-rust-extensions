"""Protocol tests for the ai-services-b lane. Run through tools/verify.py."""
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import sys
from threading import Event, Thread
import time
from urllib.parse import parse_qs, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
import harness  # noqa: E402
from harness import Port, action, items, nodes, run, titles  # noqa: E402

BINS = sys.argv[1]
KEY = "TEST-KEY-0123456789"
DOWN = (500, "oops")


# ---- Helpers

def lower(headers):
    return {name.lower(): value for name, value in headers.items()}


def web(routes):
    """The fixture server, with header names in lower case for `routes`."""
    return harness.web(lambda method, host, path, raw, headers, body: routes(method, host, path, raw, lower(headers), body))


def port_of(slug, data, origin, **effects):
    known = {"open": "host.shell.open", "copy": "host.clipboard.write", "confirm": "host.dialog.confirm",
             "paste": "host.clipboard.pasteText", "settings": "host.settings.open"}
    return Port(BINS, LANE, slug, data, {known[name]: effect for name, effect in effects.items()}, origin)


def markdown(view):
    return view["root"]["props"]["markdown"]


def button_titles(view, item=None):
    return [a["title"] for a in view["actions"] if item is None or a["id"] in item["actionIds"]]


def details(view):
    return [p.get("markdown", "") for p in items(view, "List.Item.Detail")]


def labels(root):
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(root) if n["type"].endswith("Metadata.Label")}


def empty(view):
    return items(view, "List.EmptyView")[0]


def field(view, name):
    """The props of the form field `name`, whose id ends with a changing number."""
    return next(n["props"] for n in nodes(view["root"])
                if n["type"].startswith("Form.") and (n["props"].get("id") or "").rpartition("-")[0] == name)


def picker(view):
    return view["root"]["props"]["searchBarAccessory"]["props"]


def options(view):
    return [n["props"]["value"] for n in nodes(view["root"]["props"]["searchBarAccessory"])
            if n["type"] == "List.Dropdown.Item"]


def back(view):
    return view["root"]["props"]["backActionId"]


def row(view, title):
    return next(i for i in items(view) if i["title"] == title)


def texts(item):
    return [a["text"] for a in item.get("accessories") or []]


def notice(view):
    return " ".join(e.get("title") or "" for e in view.get("effects") or [])


def last(port):
    """The last host call as (method, text)."""
    method, params = port.calls[-1]
    return method.removeprefix("host."), json.dumps(params, ensure_ascii=False)


def count(port, name):
    return sum(method == name for method, _ in port.calls)


def finished(view):
    return not view["root"]["props"].get("isLoading")


def until(port, session, check=finished, seconds=15):
    """Redraws like the app does after `invalidate`, until the view satisfies `check`."""
    end = time.monotonic() + seconds
    while True:
        view = port.refresh(session)
        if view.get("mode") == "view" and check(view):
            return view
        assert time.monotonic() < end, f"Never reached: {json.dumps(view)[:1500]}"
        time.sleep(0.05)


def private(port, *views, secret=KEY):
    """The secret is in no view and in no file."""
    for view in views:
        assert secret not in json.dumps(view), "secret in a view"
    for path in port.data.rglob("*"):
        if path.is_file():
            assert secret.encode() not in path.read_bytes(), path


def query(call):
    return {k: v[0] for k, v in parse_qs(call[3]).items()}


# ---- Every extension that needs a key says so, sends nothing, and leads to the settings

def test_missing_keys_are_explained_before_any_request(data):
    commands = {
        "openrouter-manager": ["show-credits", "show-api-keys", "create-api-key", "update-api-key"],
        "kimi-for-coding": ["kimi-for-coding-usage"], "botpress": ["list-bots"], "chatbase": ["search-agents"],
        "minimax-ai": ["ask-ai", "ai-chat"], "cloudflare-ai": ["query-cloudflare-ai"], "manus": ["list-tasks"],
        "manus-manager": ["recent-tasks", "create-task"],
    }
    with web(lambda *_: DOWN) as (origin, seen):
        for slug, names in commands.items():
            with port_of(slug, data / slug, origin, settings=True) as port:
                secret = next(p["name"] for p in port.manifest["preferences"] if p["type"] == "password")
                for name in names:
                    for value in ("", "two\nlines"):
                        session, view = port.open(name, preferences={secret: value}, arguments={"hash": "abc"})
                        assert view["root"]["type"] == "Detail" and "two" not in json.dumps(view), view
                        assert "needs your" in markdown(view) or "cannot have" in markdown(view), view
                        again = port.act(session, action(view, "Try Again"))
                        assert markdown(again) == markdown(view)
                        port.act(session, action(again, "Open Settings"))
                        assert last(port) == ("settings.open", '{"section": "extensions"}'), port.calls
                        port.dispose(session)
        assert not seen, seen


# ---- OpenRouter Manager

MANAGEMENT = {"management_key": KEY}


def key_row(number, **extra):
    return {"hash": f"hash{number}", "name": f"Key {number}", "disabled": False, "limit": 10, "limit_remaining": 7.5,
            "limit_reset": "monthly", "include_byok_in_limit": False, "usage": 2.5, "usage_daily": 0.0123,
            "created_at": "2026-01-02T03:04:05Z", "updated_at": None, "expires_at": None, **extra}


class OpenRouter:
    """The part of the API that the extension uses, with keys that really change."""

    def __init__(self, count=2):
        self.keys = [key_row(i) for i in range(count)]
        self.fail = None

    def __call__(self, method, host, path, raw, headers, body):
        assert host == "openrouter.ai" and headers["authorization"] == f"Bearer {KEY}", (host, path)
        if self.fail:
            return self.fail
        if path == "/api/v1/credits":
            return 200, {"data": {"total_credits": 25, "total_usage": 5.4321}}
        if path == "/api/v1/keys" and method == "GET":
            start = int(parse_qs(raw)["offset"][0])
            return 200, {"data": self.keys[start:start + 100]}
        if path == "/api/v1/keys":
            self.keys.append(key_row(99, **json.loads(body)))
            return 201, {"key": "sk-or-CREATED-SECRET", "data": self.keys[-1]}
        key = next((k for k in self.keys if path == f"/api/v1/keys/{k['hash']}"), None)
        if not key:
            return 404, {"error": {"message": "Not found"}}
        if method == "DELETE":
            self.keys.remove(key)
            return 200, {"deleted": True}
        if method == "PATCH":
            key.update(json.loads(body))
        return 200, {"data": key}


def test_openrouter_credits_recover_from_a_failure(data):
    api = OpenRouter()
    api.fail = (403, {"error": {"message": f"Bad key {KEY} given"}})
    with web(api) as (origin, _), port_of("openrouter-manager", data, origin, open=True, copy=True) as port:
        session, view = port.open("show-credits", preferences=MANAGEMENT)
        assert "Bad key [hidden] given" in empty(view)["description"], view
        private(port, view)
        api.fail = None
        view = port.act(session, action(view, "Refresh"))
        assert [(i["title"], texts(i)) for i in items(view)] == [
            ("Credits Left", ["$19.5679"]), ("Total Credits", ["$25.00"]), ("Total Usage", ["$5.4321"])], view
        port.act(session, action(view, "Copy Amount", row(view, "Total Usage")))
        assert "$5.4321" in last(port)[1]
        port.act(session, action(view, "Open Credits Page"))
        assert "https://openrouter.ai/settings/credits" in last(port)[1]


def test_openrouter_keys_are_listed_and_changed_once(data):
    api, answer = OpenRouter(101), {"response": 0}
    with web(api) as (origin, seen), port_of("openrouter-manager", data, origin, copy=True, confirm=lambda _: answer) as port:
        session, view = port.open("show-api-keys", preferences=MANAGEMENT)
        assert len(items(view)) == 101 and "include_disabled=true" in seen[0][3], len(items(view))
        facts = labels(view["root"]["children"][0]["children"][0])
        assert facts["Limit"] == "$10.00" and facts["Usage today"] == "$0.0123" and facts["Expires"] == "Never", facts
        port.act(session, action(view, "Copy Hash", row(view, "Key 3")))
        assert "hash3" in last(port)[1]
        writes = lambda: [(c[0], c[2]) for c in seen if c[0] != "GET"]  # noqa: E731
        port.act(session, action(view, "Delete Key", row(view, "Key 3")))
        port.act(session, action(view, "Disable Key", row(view, "Key 4")))
        assert not writes() and count(port, "host.dialog.confirm") == 2, "cancelled"
        answer["response"] = 1
        view = port.act(session, action(view, "Delete Key", row(view, "Key 3")))
        assert writes() == [("DELETE", "/api/v1/keys/hash3")] and "Key 3" not in titles(view), writes()
        assert "deleted" in notice(view)
        view = port.act(session, action(view, "Disable Key", row(view, "Key 4")))
        assert api.keys[3]["disabled"] is True and titles(view, "List.Section") == ["Enabled", "Disabled"]
        asked = count(port, "host.dialog.confirm")
        view = port.act(session, action(view, "Enable Key", row(view, "Key 4")))
        assert api.keys[3]["disabled"] is False and count(port, "host.dialog.confirm") == asked, "enabling is harmless"
        api.fail = DOWN
        port.act(session, action(view, "Delete Key", row(view, "Key 5")), error="500")
        api.fail = None
        assert "Key 5" in titles(port.act(session, action(view, "Refresh")))


def test_openrouter_create_key_copies_it_and_never_shows_it(data):
    api, clipboard = OpenRouter(0), [True]
    with web(api) as (origin, seen), port_of("openrouter-manager", data, origin, copy=lambda _: clipboard[0]) as port:
        session, view = port.open("create-api-key", preferences=MANAGEMENT)
        ids = {n: field(view, n)["id"] for n in ("name", "limit", "limit_reset", "include_byok_in_limit", "expires_at")}
        create = action(view, "Create API Key")
        port.act(session, create, error="Enter a name", **{ids["name"]: "  "})
        port.act(session, create, error="above zero", **{ids["name"]: "A", ids["limit"]: "-3"})
        port.act(session, create, error="in the future", **{ids["name"]: "A", ids["expires_at"]: "2001-01-01"})
        assert not seen
        api.fail = DOWN
        port.act(session, create, error="Key not created", **{ids["name"]: "A"})
        api.fail = None
        clipboard[0] = False
        view = port.act(session, create, **{
            ids["name"]: "Ключ 👋", ids["limit"]: "12.5", ids["limit_reset"]: "weekly",
            ids["include_byok_in_limit"]: True, ids["expires_at"]: "2099-12-31"})
        sent = json.loads(seen[-1][5])
        assert sent.pop("expires_at").startswith(("2099-12-31T", "2100-01-01T")), sent
        assert sent == {"name": "Ключ 👋", "limit": 12.5, "limit_reset": "weekly", "include_byok_in_limit": True}, sent
        assert "not copied" in notice(view) and "Copying failed" in markdown(view), view
        clipboard[0] = True
        port.act(session, action(view, "Copy API Key"))
        assert "sk-or-CREATED-SECRET" in last(port)[1]
        private(port, view, secret="sk-or-CREATED-SECRET")
        fresh = port.act(session, action(view, "Create New Key"))
        assert field(fresh, "name")["id"] != ids["name"], "the app keeps typed text by id"
        view = port.act(session, action(fresh, "Create API Key"), **{field(fresh, "name")["id"]: "Second"})
        assert json.loads(seen[-1][5]) == {"name": "Second"} and "created and copied" in notice(view), seen[-1]
        assert len(titles(port.act(session, action(view, "Show API Keys")))) == 1, "same hash in this fixture"


def test_openrouter_update_key_by_hash(data):
    api = OpenRouter()
    with web(api) as (origin, seen), port_of("openrouter-manager", data, origin) as port:
        _, view = port.open("update-api-key", preferences=MANAGEMENT, arguments={"hash": "../credits"})
        assert "No such API key" in markdown(view) and not seen, seen
        session, view = port.open("update-api-key", preferences=MANAGEMENT, arguments={"hash": "nope"})
        assert "no API key with this hash" in markdown(view), view
        assert titles(port.act(session, action(view, "Show API Keys"))) == ["Key 0", "Key 1"]
        api.fail = DOWN
        session, view = port.open("update-api-key", preferences=MANAGEMENT, arguments={"hash": " hash1 "})
        assert "500" in empty(view)["description"], view
        api.fail = None
        view = port.act(session, action(view, "Refresh"))
        assert field(view, "name")["defaultValue"] == "Key 1" and field(view, "limit")["defaultValue"] == "10", view
        values = {field(view, n)["id"]: v for n, v in
                  {"name": "New", "limit": "", "limit_reset": "", "include_byok_in_limit": False, "disabled": True}.items()}
        view = port.act(session, action(view, "Save Changes"), **values)
        assert json.loads(next(c for c in seen if c[0] == "PATCH")[5]) == {
            "name": "New", "limit": None, "limit_reset": None, "include_byok_in_limit": False, "disabled": True}
        assert "updated" in notice(view) and field(view, "name")["defaultValue"] == "New", view


# ---- Models.dev

def catalog(extra=0):
    many = {f"bulk-{i}": {"id": f"bulk-{i}", "name": f"Bulk {i}", "release_date": "2024-01-01"} for i in range(extra)}
    return {
        "acme": {"id": "acme", "name": "Acme", "doc": "https://acme.test/docs", "models": {
            "one": {"id": "one", "name": "One | 👋", "description": "A *small* model", "family": "uno", "reasoning": True,
                    "release_date": "2026-05-01", "modalities": {"input": ["text", "image"], "output": ["text"]},
                    "limit": {"context": 200000, "output": 8192}, "cost": {"input": 0.15, "output": 5, "cache_read": 0.01}},
            "old": {"id": "old", "name": "Old", "status": "deprecated", "release_date": "2020-01-01"}, **many}},
        "zeta": {"id": "zeta", "name": "Zeta", "doc": "javascript:alert(1)", "models": {
            "z/two": {"id": "z/two", "name": "Two", "release_date": "2026-06-01", "cost": {"input": 0, "output": 0}}}},
    }


def test_models_dev_search_models(data):
    with web(lambda *_: (200, catalog(60))) as (origin, seen), port_of("models-dev", data, origin, open=True, copy=True) as port:
        session, view = port.open("search-models")
        assert titles(view)[:2] == ["Two", "One | 👋"] and "Old" not in titles(view), titles(view)
        assert len(items(view)) == 50 and view["root"]["props"]["pagination"]["hasMore"]
        more = port.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        assert len(items(more)) == 62 and not more["root"]["props"]["pagination"]["hasMore"], len(items(more))
        view = port.search(session, "acme UNO reasoning")
        assert titles(view) == ["One | 👋"] and texts(items(view)[0]) == ["200K context", "$0.15 in · $5.00 out"], view
        assert titles(port.search(session, "nothing-like-this"), "List.EmptyView") == ["No models found"]
        port.search(session, "")
        view = port.act(session, picker(view)["actionId"], value="vision")
        assert titles(view) == ["One | 👋"] and picker(view)["value"] == "vision", view
        view = port.act(session, action(view, "View Details"))
        text = markdown(view)
        assert "A \\*small\\* model" in text and "| Cache read | $0.01 |" in text and "| Output | 8K |" in text, text
        assert labels(view["root"])["Provider"] == "Acme", view
        port.act(session, action(view, "Copy Provider and Model ID"))
        assert "acme/one" in last(port)[1]
        port.act(session, action(view, "Copy as JSON"))
        assert json.loads(port.calls[-1][1]["text"]) == catalog()["acme"]["models"]["one"], port.calls[-1]
        port.act(session, action(view, "Open Provider Documentation"))
        assert last(port) == ("shell.open", last(port)[1]) and "https://acme.test/docs" in last(port)[1], port.calls
        assert picker(port.act(session, back(view)))["value"] == "vision", "back keeps the filter"
        assert len(seen) == 1, "searching uses the loaded catalog"


def test_models_dev_providers_and_unsafe_links(data):
    with web(lambda *_: (200, catalog())) as (origin, _), port_of("models-dev", data, origin, open=True, copy=True) as port:
        session, view = port.open("search-providers")
        assert [(i["title"], texts(i)) for i in items(view)] == [("Acme", ["2 models"]), ("Zeta", ["1 model"])], view
        port.act(session, action(view, "Open Documentation", row(view, "Zeta")), error="cannot be opened")
        assert not port.calls
        view = port.search(session, "acm")
        assert titles(view) == ["Acme"]
        view = port.act(session, action(view, "View Models"))
        assert titles(view) == ["One | 👋", "Old"], "the search for the provider does not filter its models"
        assert titles(port.search(session, "old")) == ["Old"]
        view = port.search(session, "acm")
        assert titles(port.act(session, back(view))) == ["Acme"]


def test_models_dev_uses_the_old_catalog_when_the_network_fails(data):
    reply = [DOWN]
    with web(lambda *_: reply[0]) as (origin, seen):
        with port_of("models-dev", data, origin) as port:
            session, view = port.open("search-models")
            assert "500" in empty(view)["description"], view
            reply[0] = (200, "<html>")
            assert "could not read" in empty(port.act(session, action(view, "Refresh")))["description"]
            reply[0] = (200, catalog())
            assert titles(port.act(session, action(view, "Refresh"))) == ["Two", "One | 👋"]
        reply[0], before = DOWN, len(seen)
        with port_of("models-dev", data, origin) as port:
            assert len(items(port.open("search-models")[1])) == 2 and len(seen) == before, "fresh file, no request"
        file = data / "catalog.json"
        os.utime(file, (time.time() - 90000,) * 2)
        with port_of("models-dev", data, origin) as port:
            session, view = port.open("search-models")
            assert len(items(view)) == 2 and "Showing the catalog of" in notice(view), view
            assert titles(port.search(session, "two")) == ["Two"] and len(seen) == before + 1, "no retry per key press"
            reply[0] = (200, {**catalog(), "zeta": {"models": {}}})
            view = port.act(session, action(port.search(session, ""), "Refresh Catalog"))
            assert titles(view) == ["One | 👋"] and "updated" in notice(view), view
        file.write_text("damaged", encoding="utf-8")
        with port_of("models-dev", data, origin) as port:
            assert titles(port.open("search-models")[1]) == ["One | 👋"]


# ---- AI Stats

def stat(number, **extra):
    return {"id": f"id-{number}", "name": f"Model {number}", "slug": f"model-{number}", "creator_name": "A&B" if number % 2 else "Zed",
            "mmlu_pro": 1 - number / 100, "price_1m_input_tokens": number, "price_1m_output_tokens": 2 * number,
            "median_output_tokens_per_second": 60 + number, "last_seen": "2026-12-01T00:00:00+00:00",
            "pricing": {"price_1m_input_tokens": number}, "evaluations": {"new_test": None}, **extra}


class Table:
    def __init__(self):
        self.fail, self.rows = None, [stat(n) for n in range(1, 13)]

    def __call__(self, method, host, path, raw, headers, body):
        assert path == "/rest/v1/aa_models", path
        ask = {k: v[0] for k, v in parse_qs(raw).items()}
        if self.fail:
            return self.fail
        if ask["select"] == "creator_name":
            return 200, [{"creator_name": r["creator_name"]} for r in self.rows]
        if "id" in ask:
            wanted = ask["id"].removeprefix("in.(").removesuffix(")").split(",")
            return 200, [r for r in self.rows if r["id"] in wanted]
        if ask.get("creator_name") == "eq.A&B":
            return 200, self.rows[::2]
        return 200, self.rows if "and" not in ask else [r for r in self.rows if r["name"] in ("Model 4", "Model 7")]


def test_ai_stats_view_searches_and_ranks(data):
    table = Table()
    with web(table) as (origin, seen), port_of("ai-stats", data, origin, copy=True) as port:
        session, view = port.open("view")
        assert seen[0][1] == "bgbqdzmgxkwstjihgeef.supabase.co" and seen[0][4]["apikey"].startswith("sb_publishable_")
        assert len(items(view)) == 12 and texts(items(view)[0]) == ["61 tokens/s", "$1.00 in · $2.00 out"], view
        assert options(view)[0] == "all" and options(view)[-2:] == ["creator:A&B", "creator:Zed"], options(view)
        view = port.search(session, 'mod"el 7')
        assert titles(view) == ["Model 7", "Model 4"], "the closest name comes first"
        assert query(seen[-1])["and"] == (
            '(or(name.ilike."*mod\\"el*",slug.ilike."*mod\\"el*",creator_name.ilike."*mod\\"el*"),'
            'or(name.ilike."*7*",slug.ilike."*7*",creator_name.ilike."*7*"))'), query(seen[-1])
        port.search(session, "")
        view = port.act(session, picker(view)["actionId"], value="creator:A&B")
        assert len(items(view)) == 6 and titles(view, "List.Section") == ["A&B"], view
        view = port.act(session, picker(view)["actionId"], value="board:mmlu_pro")
        assert query(seen[-1])["order"] == "mmlu_pro.desc,name.asc" and texts(items(view)[0]) == ["99%"], view
        before = len(seen)
        view = port.search(session, "model 3")
        assert titles(view) == ["3. Model 3"] and len(seen) == before, "a leaderboard keeps its ranks"
        view = port.act(session, action(view, "View Details"))
        assert "| MMLU\\-Pro | 97% |" in markdown(view) and "Raw pricing" in markdown(view), markdown(view)
        assert "Raw evaluations" not in markdown(view), "nothing but gaps"
        port.act(session, action(view, "Copy Pricing"))
        assert port.calls[-1][1]["text"] == "Model 3 – Pricing\nInput per 1M tokens: $3.00\nOutput per 1M tokens: $6.00", port.calls
        port.act(session, action(view, "Copy All Facts"))
        assert "Benchmarks\nMMLU-Pro: 97%" in port.calls[-1][1]["text"], port.calls[-1]


def test_ai_stats_pins_are_ordered_limited_and_saved(data):
    table = Table()
    with web(table) as (origin, _):
        with port_of("ai-stats", data, origin) as port:
            session, view = port.open("view")
            for number in range(1, 11):
                view = port.act(session, action(view, "Pin Model", row(view, f"Model {number}")))
            pinned = lambda v: [i["title"] for i in items(v) if i["id"].startswith("pin-")]  # noqa: E731
            assert pinned(view) == [f"Model {n}" for n in range(10, 0, -1)] and "pinned" in notice(view), pinned(view)
            port.act(session, action(view, "Pin Model", row(view, "Model 11")), error="Unpin one first")
            view = port.act(session, action(view, "Move Pin Down", row(view, "Model 10")))
            view = port.act(session, action(view, "Move Pin Up", row(view, "Model 8")))
            assert pinned(view)[:3] == ["Model 9", "Model 8", "Model 10"], pinned(view)
            view = port.act(session, action(view, "View Details", row(view, "Model 9")))
            view = port.act(session, action(view, "Unpin Model"))
            assert view["root"]["type"] == "List" and pinned(view)[0] == "Model 8", "returns to the list"
        table.rows = [r for r in table.rows if r["id"] != "id-8"]
        with port_of("ai-stats", data, origin) as port:
            session, view = port.open("view", preferences={"AFTER_PIN_BEHAVIOR": "stay_on_detail"})
            assert pinned(view)[:2] == ["Model 8", "Model 10"], "saved, even without data"
            view = port.act(session, action(view, "View Details", row(view, "Model 12")))
            view = port.act(session, action(view, "Pin Model"))
            assert view["root"]["type"] == "Detail" and "Unpin Model" in button_titles(view), view
            assert pinned(port.act(session, back(view)))[0] == "Model 12"


def test_ai_stats_recovers_and_uses_an_own_server(data):
    table = Table()
    table.fail = (401, {"message": f"Invalid {KEY}"})
    own = {"SUPABASE_URL": "http://my.server/", "SUPABASE_ANON_KEY": KEY}
    with web(table) as (origin, seen), port_of("ai-stats", data, origin) as port:
        session, view = port.open("view", preferences=own)
        assert titles(view, "List.EmptyView") == ["Could not load the models"] and seen[0][1] == "my.server", view
        private(port, view)
        table.fail = None
        assert len(items(port.act(session, action(view, "Refresh")))) == 12
        assert options(port.search(session, ""))[-1] == "creator:Zed", "creators are loaded too"
        for bad in ("ftp://x", "https://a.b/?x="):
            _, view = port.open("view", preferences={"SUPABASE_URL": bad})
            assert titles(view, "List.EmptyView") == ["Could not load the models"], view


# ---- Kimi for Coding

def test_kimi_for_coding_usage(data):
    usage = {"user": {"userId": "u1", "region": "REGION_OVERSEA", "membership": {"level": "LEVEL_ADVANCED"}},
             "usage": {"limit": "100", "used": "26", "remaining": "74", "resetTime": "2026-12-30T10:00:00Z"},
             "limits": [{"window": {"duration": 300, "timeUnit": "TIME_UNIT_MINUTE"}, "detail": {"limit": "200", "remaining": "150"}}]}
    reply = [(401, {"error": {"message": "x"}})]
    with web(lambda *_: reply[0]) as (origin, seen), port_of("kimi-for-coding", data, origin, copy=True) as port:
        session, view = port.open("kimi-for-coding-usage", preferences={"apiKey": KEY})
        assert "credentials" in empty(view)["description"], view
        reply[0] = (200, usage)
        view = port.act(session, action(view, "Refresh"))
        assert seen[0][1:3] == ("api.kimi.com", "/coding/v1/usages") and lower(seen[0][4])["authorization"] == f"Bearer {KEY}"
        assert titles(view, "List.Section") == ["Weekly Usage", "Limit per 5 hours", "Account"], view
        assert [texts(i) for i in items(view) if i["title"] == "Usage"] == [
            ["26% used", "74% left"], ["25% used (50 of 200)", "75% left"]], view
        assert texts(row(view, "Membership")) == ["Advanced"], view
        port.act(session, action(view, "Copy Value", row(view, "User ID")))
        assert "u1" in last(port)[1]
        private(port, view)


# ---- Botpress

def test_botpress_list_bots(data):
    fail = [True]

    def api(method, host, path, raw, headers, body):
        assert (host, path, headers["x-workspace-id"]) == ("api.botpress.cloud", "/v1/admin/bots", "wkspace_1")
        if fail[0]:
            return 403, {"message": f"No access for {KEY}"}
        if "nextToken=a%2Bb" in raw:
            return 200, {"bots": [{"id": "b2", "name": ""}], "meta": {}}
        return 200, {"bots": [{"id": "b1", "name": "Помощник 👋", "updatedAt": "2026-01-02T03:04:05Z"}], "meta": {"nextToken": "a+b"}}

    with web(api) as (origin, _), port_of("botpress", data, origin, open=True, copy=True) as port:
        session, view = port.open("list-bots", preferences={"pat": KEY, "workspaceId": "wkspace_1"})
        assert "No access for [hidden]" in empty(view)["description"], view
        fail[0] = False
        view = port.act(session, action(view, "Refresh"))
        assert titles(view) == ["Помощник 👋", "Unnamed Bot"], view
        port.act(session, action(view, "Open in Studio", items(view)[0]))
        assert "https://studio.botpress.cloud/b1" in last(port)[1]
        port.act(session, action(view, "Open in Dashboard", items(view)[1]))
        assert "https://app.botpress.cloud/workspaces/wkspace_1/chatbots/b2" in last(port)[1]
        port.act(session, action(view, "Copy Bot ID", items(view)[1]))
        assert '"b2"' in last(port)[1]


# ---- Chatbase

def test_chatbase_agents_conversations_and_messages(data):
    fail = [True]

    def api(method, host, path, raw, headers, body):
        assert host == "www.chatbase.co" and headers["authorization"] == f"Bearer {KEY}"
        if fail[0]:
            return DOWN
        if path == "/api/v1/get-chatbots":
            return 200, {"chatbots": {"data": [{"id": "a1", "name": "Shop", "instructions": "Be *kind*", "size": 2048}]}}
        assert parse_qs(raw)["chatbotId"] == ["a1"], raw
        page = int(parse_qs(raw)["page"][0])
        many = [{"id": f"c{page}-{i}", "source": "Widget", "messages": [
            {"role": "assistant", "content": "**Hi** ![x](https://track.me)"}, {"role": "user", "content": f"Need <b> {page}-{i}"}]}
            for i in range(20 if page == 1 else 3)]
        return 200, {"data": many}

    with web(api) as (origin, _), port_of("chatbase", data, origin, copy=True) as port:
        session, view = port.open("search-agents", preferences={"api_key": KEY})
        assert "500" in empty(view)["description"]
        fail[0] = False
        view = port.act(session, action(view, "Refresh"))
        assert titles(view) == ["Shop"] and "Be \\*kind\\*" in details(view)[0] and labels(view["root"])["Size"] == "2 KB", view
        fail[0] = True
        failed = port.act(session, action(view, "Show Conversations"))
        assert titles(failed, "List.EmptyView") == ["Could not load the conversations"], failed
        fail[0] = False
        view = port.act(session, action(failed, "Refresh"))
        assert len(items(view)) == 20 and view["root"]["props"]["pagination"]["hasMore"]
        view = port.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        assert len(items(view)) == 23 and not view["root"]["props"]["pagination"]["hasMore"]
        view = port.act(session, action(view, "Show Messages", items(view)[0]))
        assert len(items(view)) == 2 and "![" not in "".join(details(view)), view
        port.act(session, action(view, "Copy Message", items(view)[1]))
        assert "Need <b> 1-0" in last(port)[1]
        view = port.act(session, back(port.act(session, back(view))))
        assert titles(view) == ["Shop"], view


# ---- Manus and Manus Manager

class Manus:
    def __init__(self):
        self.fail = None
        self.tasks = [{"id": f"t{i}", "status": ["completed", "failed", "running"][i % 3], "error": "Broke" if i % 3 == 1 else None,
                       "credit_usage": i, "updated_at": "1767323045",
                       "metadata": {"task_title": f"Task {i}", "task_url": f"https://manus.im/app/t{i}"}} for i in range(25)]

    def __call__(self, method, host, path, raw, headers, body):
        assert host == "api.manus.ai" and headers["api_key"] == KEY, headers
        if self.fail:
            return self.fail
        if method == "POST":
            return 200, {"task_id": "new1", "task_url": "https://manus.im/app/new1"}
        if method == "DELETE":
            self.tasks = [t for t in self.tasks if path != f"/v1/tasks/{t['id']}"]
            return 200, {"deleted": True}
        ask = {k: v[0] for k, v in parse_qs(raw).items()}
        found = [t for t in self.tasks if ask.get("status") in (None, t["status"]) and ask.get("query", "") in t["metadata"]["task_title"]]
        start = next((i + 1 for i, t in enumerate(found) if t["id"] == ask.get("after")), 0)
        page = found[start:start + 20]
        return 200, {"data": page, "has_more": start + 20 < len(found), "last_id": page[-1]["id"] if page else None}


def test_manus_list_tasks(data):
    api = Manus()
    api.fail = (401, {"message": KEY})
    with web(api) as (origin, seen), port_of("manus", data, origin, open=True, copy=True) as port:
        session, view = port.open("list-tasks", preferences={"apiKey": KEY})
        assert "rejected the API key" in empty(view)["description"], view
        private(port, view)
        api.fail = None
        view = port.act(session, action(view, "Refresh"))
        assert len(items(view)) == 20 and texts(items(view)[0]) == ["Completed"], view
        view = port.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        assert len(items(view)) == 25 and not view["root"]["props"]["pagination"]["hasMore"]
        port.act(session, action(view, "Open in Browser", items(view)[24]))
        assert "https://manus.im/app/t24" in last(port)[1]
        port.act(session, action(view, "Copy ID", items(view)[3]))
        assert '"t3"' in last(port)[1]
        view = port.act(session, picker(view)["actionId"], value="failed")
        assert len(items(view)) == 8 and picker(view)["value"] == "failed"
        assert titles(port.search(session, "Task 22")) == ["Task 22"] and query(seen[-1])["query"] == "Task 22"
        assert titles(port.search(session, "nope"), "List.EmptyView") == ["No tasks found"]


def test_manus_manager_recent_tasks_deletes_once(data):
    api, answer = Manus(), {"response": 0}
    with web(api) as (origin, seen), port_of("manus-manager", data, origin, copy=True, confirm=lambda _: answer) as port:
        session, view = port.open("recent-tasks", preferences={"apiKey": KEY})
        assert query(seen[0])["order"] == "desc" and items(view)[1]["subtitle"] == "Broke", view
        assert texts(items(view)[2])[:2] == ["2 credits", "Running"], view
        port.act(session, action(view, "Copy Task URL", items(view)[2]))
        assert "https://manus.im/app/t2" in last(port)[1]
        deletes = lambda: [c[2] for c in seen if c[0] == "DELETE"]  # noqa: E731
        port.act(session, action(view, "Delete Task", items(view)[2]))
        assert not deletes()
        answer["response"] = 1
        api.fail = DOWN
        port.act(session, action(view, "Delete Task", items(view)[2]), error="Not deleted")
        api.fail = None
        view = port.act(session, action(view, "Delete Task", items(view)[2]))
        assert deletes() == ["/v1/tasks/t2"] * 2 and "Task 2" not in titles(view) and "deleted" in notice(view), deletes()


def test_manus_manager_create_task(data):
    api = Manus()
    pick = lambda view, name: next(n["props"] for n in nodes(view["root"]) if n["props"].get("id") == name)  # noqa: E731
    with web(api) as (origin, seen):
        with port_of("manus-manager", data, origin, open=True) as port:
            session, view = port.open("create-task", preferences={"apiKey": KEY})
            prompt, create = field(view, "prompt")["id"], action(view, "Create Task")
            port.act(session, create, error="Describe the task", **{prompt: " "})
            assert not seen
            values = {prompt: "Сделай *это* 👋", "agentProfile": "manus-1.6-max", "mode": "agent"}
            api.fail = DOWN
            port.act(session, create, error="Task not created", **values)
            api.fail = None
            view = port.act(session, create, **values)
            assert json.loads(seen[-1][5]) == {"prompt": "Сделай *это* 👋", "agentProfile": "manus-1.6-max", "taskMode": "agent"}
            assert "Сделай \\*это\\* 👋" in markdown(view) and "Task created" in notice(view), view
            port.act(session, action(view, "Open in Browser"))
            assert "https://manus.im/app/new1" in last(port)[1]
            view = port.act(session, action(view, "Create Another Task"))
            assert field(view, "prompt")["id"] != prompt
        with port_of("manus-manager", data, origin) as port:
            _, view = port.open("create-task", preferences={"apiKey": KEY})
            assert (pick(view, "agentProfile")["defaultValue"], pick(view, "mode")["defaultValue"]) == ("manus-1.6-max", "agent")
            private(port, view)


# ---- MiniMax

def chunk(text=None, finish=None):
    return {"choices": [{"delta": {"content": text} if text is not None else {}, "finish_reason": finish}]}


def says(*parts):
    """A complete streamed answer."""
    return [*(chunk(p) for p in parts), chunk(finish="stop"), "[DONE]"]


@contextmanager
def minimax(answer):
    """`answer(call)` returns (status, json) or a list of events: dicts and texts are sent as SSE,
    an Event is waited for. `call` has path, key and body. Without an end the stream is cut."""
    seen = []

    class Handler(BaseHTTPRequestHandler):
        def do_POST(self):
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            call = {"path": self.path, "key": self.headers["authorization"], "body": body}
            seen.append(call)
            reply = answer(call)
            self.close_connection = True
            whole = isinstance(reply, tuple)
            self.send_response(reply[0] if whole else 200)
            self.send_header("Content-Type", "application/json" if whole else "text/event-stream; charset=utf-8")
            self.end_headers()
            try:
                if whole:
                    self.wfile.write(json.dumps(reply[1]).encode())
                    return
                for event in reply:
                    if isinstance(event, Event):
                        event.wait(20)
                        continue
                    text = event if isinstance(event, str) else json.dumps(event, ensure_ascii=False)
                    self.wfile.write(f"data: {text}\n\n".encode())
                    self.wfile.flush()
            except OSError:  # the extension stopped listening
                pass

        def log_message(self, *_):
            pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    server.daemon_threads = True
    server.handle_error = lambda *_: None
    Thread(target=server.serve_forever, daemon=True).start()
    try:
        yield f"http://127.0.0.1:{server.server_port}", seen
    finally:
        server.shutdown()
        server.server_close()


MINIMAX = {"minimaxApiKey": KEY}


def messages(call):
    return [(m["role"], m["content"]) for m in call["body"]["messages"]]


def test_minimax_ask_ai_streams_and_continues_in_chat(data):
    gate, script = Event(), []
    script.append([chunk("<thi"), chunk("nk>secret plan</think>\n\nПри"), chunk("вет"), gate, *says(", мир 👋 ![x](https://track.me)")])
    script.append(says("Second"))
    with minimax(lambda _: script.pop(0)) as (origin, seen), port_of("minimax-ai", data, origin, copy=True, paste=True) as port:
        session, view = port.open("ask-ai", preferences={**MINIMAX, "systemPrompt": "Be kind"})
        name = field(view, "question")["id"]
        port.act(session, action(view, "Ask AI"), error="Type a question", **{name: "  "})
        view = port.act(session, action(view, "Ask AI"), **{name: "Say hello"})
        assert not finished(view), view
        view = until(port, session, lambda v: "Привет" in markdown(v))
        assert not finished(view) and "мир" not in markdown(view) and "plan" not in markdown(view), "the first part shows early"
        assert action(view, "Stop") == action(port.refresh(session), "Stop"), "a redraw keeps the action id"
        gate.set()
        view = until(port, session)
        assert markdown(view) == "Привет, мир 👋 !\\[x](https://track.me)" and port.events, view
        port.act(session, action(view, "Copy Answer"))
        assert last(port)[0] == "clipboard.write" and "Привет, мир 👋" in last(port)[1]
        port.act(session, action(view, "Paste Answer"))
        assert last(port)[0] == "clipboard.pasteText" and count(port, "host.clipboard.pasteText") == 1
        call = seen[0]
        assert call["path"] == "/api.minimax.io/v1/chat/completions" and call["key"] == f"Bearer {KEY}", call
        assert messages(call)[-1] == ("user", "Say hello") and messages(call)[0][1].endswith("Be kind"), call
        assert (call["body"]["model"], call["body"]["temperature"], call["body"]["max_tokens"], call["body"]["stream"]) == (
            "MiniMax-M2.7", 0.7, 4096, True), call
        view = port.act(session, action(view, "Continue in Chat"))
        assert titles(view)[0] == "Say hello" and "мир" in details(view)[0], view
        view = port.search(session, "More")
        port.act(session, action(view, "Send Message", items(view)[0]))
        view = until(port, session)
        assert messages(seen[1])[-3:] == [("user", "Say hello"), ("assistant", "Привет, мир 👋 ![x](https://track.me)"), ("user", "More")]
        assert details(view)[0].index("Second") < details(view)[0].index("мир"), "newest first"
        private(port, view)


def test_minimax_ask_ai_explains_failures_and_recovers(data):
    replies = [
        ((200, {"base_resp": {"status_code": 1004, "status_msg": f"login fail {KEY}"}}), "rejected the API key"),
        ((429, {}), "limiting"),
        ((200, {"base_resp": {"status_code": 1008, "status_msg": "x"}}), "balance"),
        ((400, {"error": {"message": f"odd {KEY} thing"}}), "odd \\[hidden\\] thing"),
        ([chunk("Half")], "ended before the answer was complete"),
        ([chunk("<think>long"), chunk(finish="length")], "Max Tokens"),
        ([chunk(finish="stop")], "empty answer"),
        ((200, {"nothing": 1}), "could not read"),
        (says("Fine"), "Fine"),
    ]
    script = [reply for reply, _ in replies]
    with minimax(lambda _: script.pop(0)) as (origin, _), port_of("minimax-ai", data, origin) as port:
        session, view = port.open("ask-ai", preferences=MINIMAX)
        port.act(session, action(view, "Ask AI"), **{field(view, "question")["id"]: "Q"})
        for number, (_, expected) in enumerate(replies):
            view = until(port, session)
            assert expected in markdown(view), (expected, view)
            assert ("Open Settings" in button_titles(view)) == (number == 0), button_titles(view)
            private(port, view)
            if number + 1 < len(replies):
                port.act(session, action(view, "Try Again"))
        assert "Half" not in markdown(view)
        view = port.act(session, action(view, "New Question"))
        assert view["root"]["type"] == "Form"


def test_minimax_whole_answers_and_the_china_endpoint(data):
    whole = (200, {"choices": [{"message": {"content": "<think>x</think>All at once"}, "finish_reason": "length"}], "base_resp": {"status_code": 0}})
    with minimax(lambda _: whole) as (origin, seen), port_of("minimax-ai", data, origin) as port:
        session, view = port.open("ask-ai", preferences={**MINIMAX, "apiEndpoint": "china", "streamResponses": False, "conciseMode": False})
        port.act(session, action(view, "Ask AI"), **{field(view, "question")["id"]: "Q"})
        view = until(port, session)
        assert markdown(view).startswith("All at once") and "reached the Max Tokens" in markdown(view), view
        assert seen[0]["path"].startswith("/api.minimaxi.com/") and seen[0]["body"]["stream"] is False
        assert messages(seen[0]) == [("user", "Q")], "no instruction without the settings"


def test_minimax_ai_chat_keeps_conversations(data):
    gate, script, answer = Event(), [says("First answer")], {"response": 0}
    with minimax(lambda _: script.pop(0)) as (origin, seen):
        with port_of("minimax-ai", data, origin, copy=True, confirm=lambda _: answer) as port:
            session, view = port.open("ai-chat", preferences=MINIMAX)
            assert titles(view) == ["New Chat"], view
            form = port.act(session, action(view, "Send Message"))
            assert form["root"]["type"] == "Form", "nothing typed yet"
            port.act(session, action(form, "Send Message"), error="Type a message", **{field(form, "message")["id"]: ""})
            port.act(session, back(form))
            view = port.search(session, "Hello 👋")
            view = port.act(session, action(view, "Send Message", items(view)[0]))
            assert titles(view, "List.Section") == ["Current Chat", "Start"], view
            view = until(port, session)
            assert "First answer" in details(view)[0]
            again = port.act(session, action(view, "Send Message", items(view)[0]))
            assert again["root"]["type"] == "Form" and len(seen) == 1, "the sent text is not sent twice"
            script.append([chunk("Part"), gate, *says(" never")])
            view = port.act(session, action(again, "Send Message"), **{field(again, "message")["id"]: "Long\ntext"})
            view = until(port, session, lambda v: "Part" in details(v)[0])
            port.search(session, "Too early")
            port.act(session, action(view, "Send Message", items(view)[0]), error="still arriving")
            view = port.act(session, action(view, "Stop"))
            gate.set()
            assert finished(view) and "You stopped this answer" in details(view)[0] and "Part" in details(view)[0], view
            view = port.search(session, "")
            script.append(says("Whole"))
            port.act(session, action(view, "Ask Again"))
            view = until(port, session)
            assert "Whole" in details(view)[0] and "Part" not in details(view)[0], view
            assert messages(seen[-1])[-3:] == [("user", "Hello 👋"), ("assistant", "First answer"), ("user", "Long\ntext")]
            port.act(session, action(view, "Copy Conversation"))
            assert port.calls[-1][1]["text"] == "You: Hello 👋\n\nMiniMax: First answer\n\nYou: Long\ntext\n\nMiniMax: Whole"
            view = port.act(session, action(view, "New Chat"))
            assert titles(view) == ["New Chat", "Hello 👋"] and titles(view, "List.Section") == ["Start", "History"], view
            script.append(says("Other"))
            view = port.search(session, "Another")
            port.act(session, action(view, "Send Message", row(view, "New Chat")))
            assert titles(until(port, session)) == ["Another", "New Chat", "Hello 👋"]
            assert [m for m in messages(seen[-1]) if m[0] != "system"] == [("user", "Another")], "a new chat has no history"
        with port_of("minimax-ai", data, origin, confirm=lambda _: answer) as port:
            session, view = port.open("ai-chat", preferences=MINIMAX)
            assert titles(view) == ["Another", "New Chat", "Hello 👋"], "saved on this computer"
            view = port.act(session, action(view, "Open Chat", row(view, "Hello 👋")))
            assert titles(view)[0] == "Hello 👋" and "First answer" in details(view)[0]
            port.act(session, action(view, "Delete Conversation", items(view)[0]))
            answer["response"] = 1
            assert "Hello 👋" in titles(port.search(session, "x")), "cancelled"
            view = port.act(session, action(view, "Delete Conversation", items(view)[0]))
            assert titles(view) == ["Another", "New Chat"] and "deleted" in notice(view), view
            private(port, view)


def test_minimax_keeps_what_arrived_when_the_window_closes(data):
    gate = Event()
    with minimax(lambda _: [chunk("Partial"), gate]) as (origin, _), port_of("minimax-ai", data, origin) as port:
        session, _ = port.open("ai-chat", preferences=MINIMAX)
        view = port.search(session, "Q")
        port.act(session, action(view, "Send Message"))
        until(port, session, lambda v: "Partial" in details(v)[0])
        port.dispose(session)
        gate.set()
        session, view = port.open("ai-chat", preferences=MINIMAX)
        assert "Partial" in details(view)[0] and "interrupted" in details(view)[0] and finished(view), view
        assert button_titles(view, items(view)[0])[0] == "Ask Again", view


# ---- Cloudflare AI

CLOUDFLARE = {"accountId": "acc1", "apiToken": KEY, "defaultModel": "@cf/zai-org/glm-4.7-flash"}
MODELS = [("@cf/openai/gpt-oss-120b", "Text Generation"), ("@cf/zai-org/glm-4.7-flash", "Text Generation"),
          ("@cf/plain/model", "Text Generation"), ("@cf/some/painter", "Text-to-Image")]


class Cloudflare:
    def __init__(self):
        self.fail, self.gate, self.runs = None, None, []

    def __call__(self, method, host, path, raw, headers, body):
        assert host == "api.cloudflare.com" and headers["authorization"] == f"Bearer {KEY}"
        base = "/client/v4/accounts/acc1/ai/"
        assert path.startswith(base), path
        if self.fail:
            return self.fail
        if path == base + "models/search":
            return 200, {"success": True, "result": [{"name": n, "task": {"name": t}} for n, t in MODELS]}
        self.runs.append((unquote(path.removeprefix(base + "run/")), json.loads(body)))
        if self.gate:
            self.gate.wait(20)
        return 200, {"success": True, "result": {"response": f"Answer {len(self.runs)} 👋"}}


def test_cloudflare_query_asks_follows_up_and_pins(data):
    api = Cloudflare()
    api.fail = (400, {"success": False, "errors": [{"code": 9106, "message": KEY}]})
    with web(api) as (origin, _), port_of("cloudflare-ai", data, origin, copy=True, confirm={"response": 1}) as port:
        session, view = port.open("query-cloudflare-ai", preferences=CLOUDFLARE)
        assert "rejected the account ID or API token" in empty(view)["description"], view
        private(port, view)
        api.fail = None
        view = port.act(session, action(view, "Refresh"))
        assert options(view) == [n for n, _ in MODELS[:3]] and picker(view)["value"] == CLOUDFLARE["defaultModel"], view
        view = port.search(session, "What is Rust?")
        assert titles(view) == ["Ask: What is Rust?"] and items(view)[0]["subtitle"] == "Glm 4.7 Flash", view
        port.act(session, action(view, "Ask"))
        view = until(port, session)
        assert titles(view) == ["Q1: What is Rust?"] and "Answer 1 👋" in details(view)[0], view
        assert "Ask Follow-Up" not in button_titles(view), "the question is still in the search bar"
        view = port.search(session, "And Go?")
        assert button_titles(view, items(view)[0])[0] == "Ask Follow-Up"
        port.act(session, action(view, "Ask Follow-Up"))
        view = until(port, session)
        assert titles(view) == ["Q2: And Go?", "Q1: What is Rust?"], view
        assert api.runs[1] == (CLOUDFLARE["defaultModel"], {"messages": [
            {"role": "user", "content": "What is Rust?"}, {"role": "assistant", "content": "Answer 1 👋"},
            {"role": "user", "content": "And Go?"}]}), api.runs[1]
        port.act(session, action(view, "Copy Question and Answer", items(view)[1]))
        assert port.calls[-1][1]["text"] == "Q: What is Rust?\n\nA: Answer 1 👋"
        form = port.act(session, action(view, "Write a Longer Question"))
        port.act(session, action(form, "Ask Follow-Up"), **{field(form, "message")["id"]: "Two\nlines"})
        view = until(port, session)
        assert len(items(view)) == 3 and api.runs[2][1]["messages"][-1]["content"] == "Two\nlines"
        view = port.act(session, action(view, "Pin Conversation"))
        assert "Unpin Conversation" in button_titles(view) and "pinned" in notice(view)
        view = port.act(session, action(view, "Delete Conversation"))
        assert picker(view)["value"] == CLOUDFLARE["defaultModel"] and "deleted" in notice(view), view


def test_cloudflare_models_have_their_own_request_and_a_saved_list(data):
    api = Cloudflare()
    with web(api) as (origin, _):
        with port_of("cloudflare-ai", data, origin) as port:
            for model, expected in ((MODELS[0][0], {"input": [{"role": "user", "content": "Q"}]}), (MODELS[2][0], {"prompt": "Q"})):
                session, view = port.open("query-cloudflare-ai", preferences=CLOUDFLARE)
                port.act(session, picker(view)["actionId"], value=model)
                port.act(session, action(port.search(session, "Q"), "Ask"))
                until(port, session)
                assert api.runs[-1] == (model, expected), api.runs[-1]
        api.fail = DOWN
        with port_of("cloudflare-ai", data, origin) as port:
            session, view = port.open("query-cloudflare-ai", preferences=CLOUDFLARE)
            assert len(options(view)) == 3 and "models of the last time" in notice(view), view
            port.act(session, action(port.search(session, "Q"), "Ask"))
            view = until(port, session)
            assert "having problems" in details(view)[0] and "Incomplete" in texts(items(view)[0]), view
            api.fail = None
            port.act(session, action(view, "Ask Again"))
            view = until(port, session)
            assert len(items(view)) == 1 and "Answer 3" in details(view)[0], view
            _, view = port.open("query-cloudflare-ai", preferences={**CLOUDFLARE, "accountId": "../x"})
            assert "cannot have" in empty(view)["description"], view


def test_cloudflare_replaces_a_saved_model_that_ended(data):
    old = "@cf/meta/llama-3.1-8b-instruct"  # The default of version 0.1.0.
    api = Cloudflare()
    with web(api) as (origin, _):
        with port_of("cloudflare-ai", data, origin) as port:
            session, view = port.open("query-cloudflare-ai", preferences={**CLOUDFLARE, "defaultModel": old})
            assert picker(view)["value"] == CLOUDFLARE["defaultModel"], view
            port.act(session, action(port.search(session, "Q"), "Ask"))
            until(port, session)
        # A conversation of the old version still names the old model.
        saved = [p for p in data.rglob("*.json") if CLOUDFLARE["defaultModel"] in p.read_text(encoding="utf-8")]
        assert saved
        for path in saved:
            path.write_text(path.read_text(encoding="utf-8").replace(CLOUDFLARE["defaultModel"], old), encoding="utf-8")
        with port_of("cloudflare-ai", data, origin) as port:
            session, view = port.open("conversations", preferences=CLOUDFLARE)
            port.act(session, action(view, "Continue Conversation"))
            port.act(session, action(port.search(session, "More"), "Ask Follow-Up"))
            view = until(port, session)
            assert titles(view) == ["Q2: More", "Q1: Q"] and api.runs[1][0] == CLOUDFLARE["defaultModel"], api.runs
            api.fail = (400, {"success": False, "errors": [{"code": 5007, "message": "No such model"}]})
            port.act(session, action(port.search(session, "Third"), "Ask Follow-Up"))
            assert "no longer has this model" in details(until(port, session))[0]


def test_cloudflare_conversations_are_searched_pinned_and_deleted(data):
    api, answer = Cloudflare(), {"response": 0}
    with web(api) as (origin, _), port_of("cloudflare-ai", data, origin, copy=True, confirm=lambda _: answer) as port:
        _, view = port.open("conversations")
        assert titles(view, "List.EmptyView") == ["No conversations yet"], "works without an account"
        for text in ("Alpha", "Beta", "Gamma"):
            session, _ = port.open("query-cloudflare-ai", preferences=CLOUDFLARE)
            port.act(session, action(port.search(session, text), "Ask"))
            until(port, session)
            port.dispose(session)
        session, view = port.open("conversations", preferences=CLOUDFLARE)
        assert titles(view) == ["Gamma", "Beta", "Alpha"] and items(view)[0]["subtitle"] == "Answer 3 👋", view
        view = port.act(session, action(view, "Pin Conversation", row(view, "Alpha")))
        assert titles(view, "List.Section") == ["Pinned", "Recent"] and titles(view)[0] == "Alpha", view
        port.act(session, action(view, "Copy Last Answer", row(view, "Beta")))
        assert "Answer 2" in last(port)[1]
        assert titles(port.search(session, "answer 2")) == ["Beta"], "answers are searched too"
        view = port.act(session, action(port.search(session, "beta"), "Continue Conversation"))
        assert titles(view) == ["Q1: Beta"] and "Ask Follow-Up" not in button_titles(view), view
        port.act(session, action(port.search(session, "More"), "Ask Follow-Up"))
        view = until(port, session)
        assert titles(view) == ["Q2: More", "Q1: Beta"]
        port.act(session, back(view))
        view = port.search(session, "")
        assert titles(view) == ["Alpha", "Beta", "Gamma"], titles(view)
        port.act(session, action(view, "Delete Conversation", row(view, "Gamma")))
        port.act(session, action(view, "Delete All Conversations"))
        assert len(items(port.search(session, ""))) == 3, "cancelled"
        answer["response"] = 1
        view = port.act(session, action(view, "Delete Conversation", row(view, "Gamma")))
        assert titles(view) == ["Alpha", "Beta"]
        view = port.act(session, action(view, "Delete All Conversations"))
        assert titles(view, "List.EmptyView") == ["No conversations yet"] and "All conversations" in notice(view), view


def test_cloudflare_answer_can_be_stopped(data):
    api = Cloudflare()
    api.gate = Event()
    with web(api) as (origin, _), port_of("cloudflare-ai", data, origin) as port:
        session, _ = port.open("query-cloudflare-ai", preferences=CLOUDFLARE)
        view = port.act(session, action(port.search(session, "Q"), "Ask"))
        assert not finished(view) and "Waiting" in details(view)[0], view
        view = port.act(session, action(view, "Stop"))
        assert finished(view) and "You stopped" in details(view)[0], view
        api.gate.set()
        assert "Ask Again" in button_titles(view)


if __name__ == "__main__":
    run(globals())
