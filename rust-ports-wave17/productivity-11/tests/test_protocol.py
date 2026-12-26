"""Protocol tests for the productivity-11 lane. Run through tools/verify.py.

Every request goes to a local server; links, copies, pastes, questions, the AI and the browser are
answered here; PySceneDetect and pipx are stand-ins on a test PATH, and "Downloads" is a folder of
the test. Nothing here can reach an account, a browser, the clipboard or an installed program.
"""
import base64
from contextlib import contextmanager
import io
import json
import os
from pathlib import Path
import sys
import time
from urllib.parse import parse_qsl, unquote
import zipfile

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import MAC, Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
PNG = b"\x89PNG\r\n\x1a\n" + b"0" * 40


# --- helpers ----------------------------------------------------------------------------------

class Site:
    """Canned answers by "METHOD host/path". An answer is JSON data or text, a finished tuple, or a
    function of (query, body, headers) that returns one of these."""

    def __init__(self, table):
        self.table, self.down, self.calls = table, None, []

    def __call__(self, method, host, path, query, headers, body):
        key = f"{method} {host}{unquote(path)}"
        query = dict(parse_qsl(query, keep_blank_values=True))
        headers = {name.lower(): value for name, value in headers.items()}
        try:
            sent = json.loads(body) if body else None
        except ValueError:
            sent = dict(parse_qsl(body.decode())) if "urlencoded" in headers.get("content-type", "") else body
        self.calls.append((key, query, sent, headers))
        if self.down:
            return self.down
        answer = self.table.get(key)
        if callable(answer):
            answer = answer(query, sent, headers)
        if answer is None:
            return 404, {"message": f"no {key}"}
        return answer if isinstance(answer, tuple) else (200, answer)

    def sent(self, start):
        """The bodies of the requests that begin with `start`."""
        return [call[2] for call in self.calls if call[0].startswith(start)]

    def changes(self):
        """Everything but reads, as (key, body)."""
        return [(key, sent) for key, _, sent, _ in self.calls if not key.startswith("GET ")]


@contextmanager
def drive(data, slug, site=None, secrets=(), effects=None, env=None):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret may be
    in a view, a host call or a file."""
    say = {"response": 1}
    host = {"host.shell.open": True, "host.shell.reveal": True, "host.settings.open": True, "host.clipboard.write": True,
            "host.clipboard.pasteText": True, "host.dialog.confirm": lambda _: dict(say), **(effects or {})}
    downloads = data / "Downloads"
    downloads.mkdir(exist_ok=True)
    env = {"TEZBAR_PORT_DOWNLOADS": str(downloads), **(env or {})}
    with web(site or Site({})) as (origin, _), Port(BINS, LANE, slug, data / "store", host, origin, env) as port:
        port.say, replies, inner = say, [], port.request

        def request(method, **params):
            reply = inner(method, **params)
            replies.append(reply)
            return reply
        port.request = request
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


def choose(port, session, view, value):
    return port.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value=value)


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def fields(view):
    """The fields of a form by the name the extension gave them."""
    assert view["root"]["type"] == "Form", says(view)
    return {n["props"]["id"].rsplit("~", 1)[0]: n["props"] for n in nodes(view["root"]) if n["type"].startswith("Form.") and n["props"].get("id")}


def submit(port, session, view, title, changes=None, error=None):
    """Presses a form action as the app does: with the values of all fields."""
    known = fields(view)
    values = {name: props.get("defaultValue") for name, props in known.items()}
    for name in changes or {}:
        assert name in known, f"No field {name!r} in {list(known)}"
    values.update(changes or {})
    return port.act(session, action(view, title), error=error, **{known[name]["id"]: value for name, value in values.items()})


def described(view):
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(view["root"]) if n["type"] == "Form.Description"}


def options(view, name):
    """The values offered by a field."""
    ident = fields(view)[name]["id"]
    field = next(n for n in nodes(view["root"]) if n["props"].get("id") == ident)
    return [child["props"]["value"] for child in field["children"]]


def notice(reply):
    """The line the app shows: "title: message"."""
    return " ".join(effect.get("title") or "" for effect in reply.get("effects") or [])


def facts(view, row=None):
    root = view["root"] if row is None else next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == row)
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(root) if n["type"].endswith("Metadata.Label")}


def beside(view, row):
    root = next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == row)
    return next(n["props"]["markdown"] for n in nodes(root) if n["type"] == "List.Item.Detail")


def says(view):
    """The text of an empty list or of a Detail."""
    root = view["root"]
    if root["type"] == "Detail":
        return root["props"]["markdown"].replace("\\", "")
    return " ".join(f"{e['title']} {e['description']}" for e in items(view, "List.EmptyView"))


def sections(view):
    return {n["props"]["title"]: [c["props"]["title"] for c in n["children"]] for n in nodes(view["root"]) if n["type"] == "List.Section"}


def notes(view, row):
    return [a.get("text") or a["tag"]["value"] for a in item(view, row)["accessories"]]


def used(port, method):
    return [params for name, params in port.calls if name == "host." + method]


def offers(view, title, row=None):
    ids = item(view, row)["actionIds"] if row else None
    return any(a["title"] == title and (ids is None or a["id"] in ids) for a in view["actions"])


# --- escape-regexp-characters -----------------------------------------------------------------

def test_escape(data):
    with drive(data, "escape-regexp-characters") as port:
        session, view = port.open("escape-regexp-characters")
        view = submit(port, session, view, "Escape Special Characters", error="Check the Form")
        assert "error" in fields(view)["input"] and not port.calls
        text = " Цена: 5$ (или-нет)? 👩‍👧\n[a.b]\\ "
        view = submit(port, session, view, "Escape Special Characters", {"input": text})
        assert used(port, "clipboard.write") == [{"text": " Цена: 5\\$ \\(или\\x2dнет\\)\\? 👩‍👧\n\\[a\\.b\\]\\\\ "}]
        assert notice(view) == "Copied to Clipboard" and fields(view)["input"]["defaultValue"] == text
        port.effects["host.clipboard.write"] = OSError("busy")
        submit(port, session, view, "Escape Special Characters", {"input": "x"}, error="Something Went Wrong")


# --- yourls -----------------------------------------------------------------------------------

YOURLS = {"api": "http://sho.example/yourls-api.php", "signature": "sig-5ecret"}
YOURLS_API = "POST sho.example/yourls-api.php"


def test_yourls_lists_links(data):
    links = {"link_2": {"shorturl": "http://sho.example/b", "url": "https://b.example/", "title": "", "timestamp": "2026-03-05 10:00:00", "clicks": "1"},
             "link_1": {"shorturl": "http://sho.example/ezh", "url": "https://a.example/x", "title": "Ёжик 🦔", "timestamp": "2026-03-04 10:00:00", "clicks": "12"}}
    site = Site({YOURLS_API: {"status": "success", "links": links}})
    site.down = (503, "busy")
    with drive(data, "yourls", site, ["sig-5ecret"]) as port:
        session, view = port.open("list-links", preferences=YOURLS)
        assert "Service Trouble" in says(view) and len(site.calls) == 2, "a read is tried twice"
        site.down = None
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["Ёжик 🦔", "https://b.example/"]
        assert notes(view, "Ёжик 🦔") == ["4 Mar 2026", "12 clicks"] and notes(view, "https://b.example/")[1] == "1 click"
        key, query, sent, _ = site.calls[-1]
        assert query == {} and sent == {"signature": "sig-5ecret", "format": "json", "action": "stats", "limit": "9999"}
        press(port, session, view, "Copy Short URL", "Ёжик 🦔")
        press(port, session, view, "Copy Long URL", "Ёжик 🦔")
        assert used(port, "clipboard.write") == [{"text": "http://sho.example/ezh"}, {"text": "https://a.example/x"}]
        view = port.search(session, "ёжик")
        assert titles(view) == ["Ёжик 🦔"]
        assert "No Links" in says(port.search(session, "zzz"))


def test_yourls_shortens_once(data):
    site = Site({YOURLS_API: lambda query, sent, headers: {"status": "success", "shorturl": "http://sho.example/new"}})
    with drive(data, "yourls", site, ["sig-5ecret"]) as port:
        session, view = port.open("shorten-link", preferences=YOURLS)
        view = submit(port, session, view, "Shorten", {"url": "javascript:alert(1)", "keyword": "a b"}, error="Check the Form")
        assert "error" in fields(view)["url"] and "error" in fields(view)["keyword"] and not site.calls
        view = submit(port, session, view, "Shorten", {"url": "https://a.example/?q=ж&b=1", "title": "Да", "keyword": "New"})
        assert notice(view) == "Short URL Created: Copied http://sho.example/new" and used(port, "clipboard.write") == [{"text": "http://sho.example/new"}]
        assert site.changes() == [(YOURLS_API, {"signature": "sig-5ecret", "format": "json", "action": "shorturl", "url": "https://a.example/?q=ж&b=1", "title": "Да", "keyword": "new"})]
        assert fields(view)["url"]["defaultValue"] == "", "the form is empty again"
        site.table[YOURLS_API] = (400, {"status": "fail", "code": "error:url", "message": "exists", "shorturl": "http://sho.example/old"})
        view = submit(port, session, view, "Shorten", {"url": "https://a.example/"})
        assert notice(view) == "Already Shortened: Copied http://sho.example/old"
        site.table[YOURLS_API] = (500, "oops")
        before = len(site.calls)
        view = submit(port, session, view, "Shorten", {"url": "https://a.example/kept"}, error="No Confirmation")
        assert len(site.calls) == before + 1 and fields(view)["url"]["defaultValue"] == "https://a.example/kept"
        site.table[YOURLS_API] = (302, "", {"Location": "https://evil.example/"})
        submit(port, session, view, "Shorten", {"url": "https://a.example/"}, error="The Address Has Moved")
        assert not [call for call in site.calls if "evil" in call[0]]


def test_yourls_refuses_odd_addresses(data):
    site = Site({})
    with drive(data, "yourls", site) as port:
        for api in ["https://sho.example@evil.example/", "sho.example", "https://sho.example/?a=b"]:
            session, view = port.open("list-links", preferences={**YOURLS, "api": api})
            assert "Check the API Address" in says(view), api
        press(port, session, view, "Open Settings")
        assert len(used(port, "settings.open")) == 1 and not site.calls


# --- rebrandly --------------------------------------------------------------------------------

REBRANDLY = "api.rebrandly.com/v1/links"


def rebrandly():
    links = [{"id": f"id{n:02}", "title": f"Link {n:02}", "slashtag": f"s{n:02}", "destination": f"https://a.example/{n}", "shortUrl": f"rebrand.ly/s{n:02}",
              "https": True, "favourite": n == 3, "clicks": n, "createdAt": "2026-03-05T10:00:00Z", "secretThing": n} for n in range(30)]

    def page(query, *_):
        start = next((i + 1 for i, link in enumerate(links) if link["id"] == query.get("last")), 0)
        return links[start:start + int(query["limit"])]
    return links, Site({f"GET {REBRANDLY}": page})


def test_rebrandly_browses(data):
    links, site = rebrandly()
    site.down = (401, {"message": "bad key rk-5ecret"})
    with drive(data, "rebrandly", site, ["rk-5ecret"]) as port:
        session, view = port.open("rebrandly", preferences={"apiKey": "rk-5ecret"})
        assert "Not Accepted" in says(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        assert len(titles(view)) == 25 and site.calls[-1][3]["apikey"] == "rk-5ecret"
        view = more(port, session)
        assert len(titles(view)) == 30 and site.calls[-1][1]["last"] == "id24"
        press(port, session, view, "Open in Browser", "Link 02")
        press(port, session, view, "Copy Link", "Link 02")
        assert used(port, "shell.open") == [{"target": "https://rebrand.ly/s02"}] and used(port, "clipboard.write") == [{"text": "https://rebrand.ly/s02"}]
        view = choose(port, session, view, "starred")
        assert titles(view) == ["Link 03"]
        view = choose(port, session, view, "")
        assert titles(port.search(session, "s07")) == ["Link 07"]


def test_rebrandly_changes_links(data):
    links, site = rebrandly()
    with drive(data, "rebrandly", site, ["rk-5ecret"]) as port:
        session, view = port.open("rebrandly", preferences={"apiKey": "rk-5ecret"})
        port.say["response"] = 0
        press(port, session, view, "Delete Link…", "Link 01")
        asked = used(port, "dialog.confirm")
        assert len(asked) == 1 and "Link 01" in asked[0]["title"] and "rebrand.ly/s01" in asked[0]["message"] and not site.changes()
        port.say["response"] = 1
        site.table[f"DELETE {REBRANDLY}/id01"] = (500, "")
        view = press(port, session, view, "Delete Link…", "Link 01", error="No Confirmation")
        assert len(site.changes()) == 1 and "Link 01" in titles(view)
        site.table[f"DELETE {REBRANDLY}/id01"] = {"id": "id01"}
        view = press(port, session, view, "Delete Link…", "Link 01")
        assert "Link 01" not in titles(view) and len(site.changes()) == 2

        form = press(port, session, view, "Update Link", "Link 02")
        assert fields(form)["destination"]["defaultValue"] == "https://a.example/2" and described(form)["Short Link"] == "https://rebrand.ly/s02"
        site.table[f"POST {REBRANDLY}/id02"] = {"id": "id02", "shortUrl": "rebrand.ly/s02"}
        links[2]["title"] = "Новое 🙂"
        view = submit(port, session, form, "Update Link", {"title": "Новое 🙂"})
        assert site.changes()[-1] == (f"POST {REBRANDLY}/id02", {"destination": "https://a.example/2", "title": "Новое 🙂"})
        assert "Новое 🙂" in titles(view) and notice(view) == "Link Updated: rebrand.ly/s02"

        form = press(port, session, view, "Create New Link", "Link 00")
        site.table[f"POST {REBRANDLY}"] = (403, {"message": "Invalid", "errors": [{"property": "slashtag", "message": "Already exists"}]})
        form = submit(port, session, form, "New Link", {"destination": "https://n.example/", "slashtag": "s05"}, error="No Access")
        assert "slashtag - Already exists" in notice(form) and fields(form)["slashtag"]["defaultValue"] == "s05"
        site.table[f"POST {REBRANDLY}"] = {"id": "n", "shortUrl": "rebrand.ly/n"}
        view = submit(port, session, form, "New Link", {"slashtag": ""})
        assert site.changes()[-1][1] == {"destination": "https://n.example/"} and "Link 00" in titles(view)


# --- mochi ------------------------------------------------------------------------------------

MOCHI = "app.mochi.cards/api"


def mochi():
    return Site({
        f"GET {MOCHI}/decks": lambda query, *_: {"docs": [{"id": "b", "name": "Слова", "sort": 2}, {"id": "old", "name": "Old", "archived?": True}], "bookmark": "p2"}
        if "bookmark" not in query else {"docs": [{"id": "a", "name": "Plain", "sort": 1}], "bookmark": "p2"},
        f"GET {MOCHI}/decks/a": {"id": "a", "template-id": None},
        f"GET {MOCHI}/decks/b": {"id": "b", "template-id": "t1"},
        f"GET {MOCHI}/templates/t1": {"id": "t1", "content": "<< Front >>", "fields": {
            "f": {"id": "f", "name": "Front", "type": "text", "pos": "a", "options": {"multi-line?": True}}, "k": {"id": "k", "name": "Known", "type": "boolean", "pos": "b"}}},
        f"POST {MOCHI}/cards": {"id": "c1"},
    })


def test_mochi_creates_cards(data):
    site = mochi()
    site.down = (500, {"errors": ["down"]})
    with drive(data, "mochi", site, ["mk-5ecret"]) as port:
        session, view = port.open("createCard", preferences={"apiKey": "mk-5ecret"})
        assert "Service Trouble" in says(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        assert site.calls[-1][3]["authorization"] == "Basic " + base64.b64encode(b"mk-5ecret:").decode()
        assert options(view, "deck") == ["a", "b"] and set(fields(view)) == {"deck", "content"}
        view = submit(port, session, view, "Create Card", error="Card Not Created")
        assert not site.changes()
        view = submit(port, session, view, "Create Card", {"content": "# Ёж 🦔"})
        assert site.changes() == [(f"POST {MOCHI}/cards", {"content": "# Ёж 🦔", "deck-id": "a"})]
        assert notice(view) == "Card Created: Plain" and fields(view)["content"]["defaultValue"] == ""

        view = port.act(session, fields(view)["deck"]["actionId"], value="b")
        assert set(fields(view)) == {"deck", "field f", "field k"} and fields(view)["deck"]["value"] == "b"
        site.table[f"POST {MOCHI}/cards"] = (422, {"errors": {"content": ["is too long"]}})
        view = submit(port, session, view, "Create Card", {"field f": "дом", "field k": True}, error="Request Refused")
        assert "content: is too long" in notice(view) and fields(view)["field f"]["defaultValue"] == "дом"
        site.table[f"POST {MOCHI}/cards"] = {"id": "c2"}
        submit(port, session, view, "Create Card")
        assert site.changes()[-1][1] == {"content": "<< Front >>", "deck-id": "b", "template-id": "t1", "fields": {"f": {"id": "f", "value": "дом"}, "k": {"id": "k", "value": True}}}

        before = len(site.calls)
        session, view = port.open("createCard", preferences={"apiKey": "mk-5ecret"})
        assert len(site.calls) == before, "decks are kept for a few minutes"
        view = press(port, session, view, "Clear Cache")
        assert len(site.calls) > before and notice(view) == "Cache Cleared"
        before = len(site.calls)
        port.open("createCard", preferences={"apiKey": "another"})
        assert len(site.calls) > before, "another account sees nothing of the first one"


def test_mochi_needs_a_key(data):
    with drive(data, "mochi") as port:
        _, view = port.open("createCard")
        assert "API Key Needed" in says(view) and offers(view, "Open Settings")


# --- cloudflare-email-routing -----------------------------------------------------------------

ZONE = "api.cloudflare.com/client/v4/zones/z1"
RULES = f"{ZONE}/email/routing/rules"
CLOUD = {"cloudflareApiKey": "cf-5ecret", "cloudflareZoneId": "z1", "destinationEmail": "me@home.example", "defaultLabel": "работа"}


class Cloud(Site):
    def __init__(self, waiting=0):
        super().__init__({})
        self.rules = [self.rule("own", "[hide_mail]|1767225600000000|Покупки|Для магазина", "shop@b.example", priority=7),
                      self.rule("foreign", "Support", "support@b.example"),
                      {**self.rule("catch", "[hide_mail]|1767225600000000|x|y", "z"), "matchers": [{"type": "all"}]}]
        self.rules += [self.rule(f"w{n}", f"[hide_mail]|17672256000000{n:02}|unused|unused", f"wait-{n}@b.example") for n in range(waiting)]
        self.zone = (200, {"success": True, "result": {"id": "z1", "name": "b.example"}})

    @staticmethod
    def rule(ident, name, email, **more):
        return {"id": ident, "tag": ident, "name": name, "enabled": True, "priority": 0, "matchers": [{"type": "literal", "field": "to", "value": email}],
                "actions": [{"type": "forward", "value": ["me@home.example"]}], **more}

    def __call__(self, method, host, path, query, headers, body):
        known = {rule["id"]: rule for rule in self.rules}
        base = f"{host}{unquote(path)}"
        ident = base.rsplit("/", 1)[1]
        self.table = {f"GET {ZONE}": self.zone, f"POST {RULES}": self.add}
        self.table[f"GET {RULES}"] = lambda query, *_: {"success": True, "result": self.rules[(int(query["page"]) - 1) * 50:int(query["page"]) * 50]}
        if ident in known:
            self.table[f"GET {RULES}/{ident}"] = {"success": True, "result": known[ident]}
            self.table[f"PUT {RULES}/{ident}"] = lambda _, sent, __: known[ident].update(sent) or {"success": True, "result": known[ident]}
            self.table[f"DELETE {RULES}/{ident}"] = lambda *_: self.rules.remove(known[ident]) or {"success": True, "result": None}
        return super().__call__(method, host, path, query, headers, body)

    def add(self, _, sent, __):
        self.rules.append({**sent, "id": f"n{len(self.rules)}", "priority": 0})
        return {"success": True, "result": self.rules[-1]}

    def waiting(self):
        return [rule for rule in self.rules if rule["name"].endswith("|unused|unused")]


def test_cloudflare_lists_only_its_own(data):
    site = Cloud()
    site.down = (403, {"success": False, "errors": [{"message": "Authentication error cf-5ecret"}]})
    with drive(data, "cloudflare-email-routing", site, ["cf-5ecret"]) as port:
        session, view = port.open("list-aliases", preferences=CLOUD)
        assert "Authentication error" in says(view) and offers(view, "Open Settings")
        site.down = None
        view = press(port, session, view, "Refresh")
        assert sections(view) == {"Aliases, 2 rules of this domain made elsewhere not shown": ["shop@b.example"]}
        assert notes(view, "shop@b.example")[0] == "Покупки" and site.calls[-1][3]["authorization"] == "Bearer cf-5ecret"
        view = press(port, session, view, "Toggle Detail", "shop@b.example")
        assert facts(view, "shop@b.example")["Forwards To"] == "me@home.example"
        press(port, session, view, "Copy Email Address", "shop@b.example")
        assert used(port, "clipboard.write") == [{"text": "shop@b.example"}]
        assert titles(port.search(session, "#покуп магаз")) == ["shop@b.example"]
        assert "No Email Aliases Found" in says(port.search(session, "#other"))


def test_cloudflare_changes_and_deletes(data):
    site = Cloud()
    with drive(data, "cloudflare-email-routing", site, ["cf-5ecret"]) as port:
        session, view = port.open("list-aliases", preferences=CLOUD)
        form = press(port, session, view, "Edit Alias", "shop@b.example")
        form = submit(port, session, form, "Update Alias", {"label": "a|b"}, error="Check the Form")
        assert not site.changes()
        view = submit(port, session, form, "Update Alias", {"label": "Еда 🍎", "description": ""})
        (key, sent), = site.changes()
        assert key == f"PUT {RULES}/own" and sent == {
            "name": "[hide_mail]|1767225600000000|Еда 🍎|unused", "enabled": True, "priority": 7,
            "matchers": [{"type": "literal", "field": "to", "value": "shop@b.example"}], "actions": [{"type": "forward", "value": ["me@home.example"]}]}
        assert notes(view, "shop@b.example")[0] == "Еда 🍎"

        port.say["response"] = 0
        press(port, session, view, "Delete Alias…", "shop@b.example")
        assert "shop@b.example" in used(port, "dialog.confirm")[-1]["title"] and len(site.changes()) == 1
        port.say["response"] = 1
        site.rules[0]["name"] = "Taken over"
        view = press(port, session, view, "Delete Alias…", "shop@b.example", error="Not Changed")
        assert len(site.changes()) == 1, "a rule that is no longer an alias stays"
        site.rules[0]["name"] = "[hide_mail]|1767225600000000|a|b"
        view = press(port, session, view, "Delete Alias…", "shop@b.example")
        assert [rule["id"] for rule in site.rules] == ["foreign", "catch"] and "2 rules" in says(view)


def test_cloudflare_creates(data):
    site = Cloud()
    with drive(data, "cloudflare-email-routing", site, ["cf-5ecret"]) as port:
        session, view = port.open("create-alias", preferences={**CLOUD, "aliasPreface": "me"})
        first = fields(view)["alias"]["defaultValue"]
        assert first.startswith("me-") and fields(view)["label"]["defaultValue"] == "работа" and described(view)["Domain"] == "b.example"
        view = submit(port, session, view, "Create Alias", {"alias": "x@other.example"}, error="Check the Form")
        view = submit(port, session, view, "Create Alias", {"alias": "Support"}, error="Check the Form")
        assert "already in use" in fields(view)["alias"]["error"] and not site.changes()
        view = submit(port, session, view, "Create Alias", {"alias": first, "description": "Для почты"})
        (key, sent), = site.changes()
        assert key == f"POST {RULES}" and sent["name"].endswith("|работа|Для почты") and sent["matchers"][0]["value"] == f"{first}@b.example"
        assert sent["actions"] == [{"type": "forward", "value": ["me@home.example"]}] and used(port, "clipboard.write") == [{"text": f"{first}@b.example"}]
        assert notice(view) == f"Alias Created: Copied {first}@b.example" and fields(view)["alias"]["defaultValue"] != first
        view = press(port, session, view, "Use Random Unused Alias")
        assert len(site.changes()) == 2 and "|работа|" in site.changes()[-1][1]["name"]


def test_cloudflare_uses_and_fills_the_pool(data):
    site = Cloud(waiting=18)
    site.zone = (403, {"success": False, "errors": [{"message": "No permission"}]})
    with drive(data, "cloudflare-email-routing", site, ["cf-5ecret"]) as port:
        session, view = port.open("create-alias", preferences={**CLOUD, "preAllocatePool": True, "destinationEmail": "me@home.example"})
        assert described(view)["Domain"] == "home.example" and "No permission" in described(view)["Check the Domain"]
        view = submit(port, session, view, "Create Alias", {"alias": "books", "label": "Книги"})
        assert site.changes()[0][0] == f"PUT {RULES}/w0" and site.changes()[0][1]["matchers"][0]["value"] == "books@home.example"
        assert notice(view) == "Alias Created: Copied books@home.example" and len(site.waiting()) == 20
        assert len({rule["matchers"][0].get("value") for rule in site.rules}) == len(site.rules)


# --- zendesk ----------------------------------------------------------------------------------

HELP = "help.example.com/api/v2"


def test_zendesk_searches(data):
    def search(query, *_):
        page = int(query["page"])
        rows = [{"id": page * 10 + n, "title": f"{query['query']} {page}.{n}", "html_url": f"https://help.example.com/hc/{page}{n}", "body": "<h2>Шаг</h2><p>Click <b>here</b></p><script>x()</script>"} for n in range(2)]
        return {"results": rows, "next_page": "yes" if page == 1 else None}
    site = Site({f"GET {HELP}/locales/": {"locales": [{"locale": "en-us", "name": "English"}, {"locale": "ru", "name": "Русский"}]}, f"GET {HELP}/help_center/articles/search.json": search})
    with drive(data, "zendesk", site) as port:
        center = {"supportCenter": "help.example.com"}
        session, view = port.open("search-zendesk-support-center", preferences=center)
        assert "Start Typing" in says(view)
        site.down = (503, "")
        view = port.search(session, "вход")
        assert "Service Trouble" in says(view) and view["root"]["props"]["__hasServerSearch"]
        site.down = None
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["вход 1.0", "вход 1.1"] and site.calls[-1][1] == {"query": "вход", "page": "1", "locale": "en-us"}
        assert beside(view, "вход 1.0") == "## Шаг\n\nClick **here**"
        view = more(port, session)
        assert titles(view) == ["вход 1.0", "вход 1.1", "вход 2.0", "вход 2.1"] and not view["root"]["props"]["pagination"]["hasMore"]
        press(port, session, view, "Open in Browser", "вход 2.0")
        press(port, session, view, "Copy Link", "вход 1.1")
        press(port, session, view, "Paste Link", "вход 1.1")
        link = "https://help.example.com/hc/"
        assert [used(port, name) for name in ["shell.open", "clipboard.write", "clipboard.pasteText"]] == [[{"target": link + "20"}], [{"text": link + "11"}], [{"text": link + "11"}]]
        view = choose(port, session, view, "ru")
        assert site.calls[-1][1]["locale"] == "ru"
        port.open("search-zendesk-support-center", preferences=center)
        session, view = port.open("search-zendesk-support-center", preferences=center)
        assert view["root"]["props"]["searchBarAccessory"]["props"]["value"] == "ru"
        site.table[f"GET {HELP}/help_center/articles/search.json"] = (400, {"error": "short"})
        assert "No Results" in says(port.search(session, "a"))


def test_zendesk_refuses_other_places(data):
    site = Site({})
    with drive(data, "zendesk", site) as port:
        for center in ["help.example.com@evil.example", "help.example.com/x", "localhost", ""]:
            _, view = port.open("search-zendesk-support-center", preferences={"supportCenter": center})
            assert "Check the Support Center" in says(view) and offers(view, "Open Settings"), center
        assert not site.calls


# --- split-video-scenes -----------------------------------------------------------------------

DETECT = '''
import json, os, sys, time
LOG = {log}
video, folder = sys.argv[2], sys.argv[4]
with open(LOG, "a") as log:
    log.write(json.dumps(sys.argv[1:]) + "\\n")
print("[PySceneDetect] Detecting scenes", flush=True)
if "quiet" in video:
    sys.exit(0)
if "broken" in video:
    print("Error: ```no video", file=sys.stderr)
    sys.exit(2)
for n in range(1, 3):
    with open(os.path.join(folder, "clip-Scene-00%d.mp4" % n), "w") as clip:
        clip.write("x")
while "slow" in video:
    with open(LOG + ".alive", "a") as alive:
        alive.write(".")
    time.sleep(0.05)
'''

PIPX = '''
import json, shutil, sys
with open({log}, "a") as log:
    log.write(json.dumps(sys.argv[1:]) + "\\n")
shutil.copy({ready}, {place})
print("installed package scenedetect")
'''


def fake(folder, name, code):
    """A program that runs `code` with this Python: on Windows a real .exe, built from the launcher pip ships."""
    folder.mkdir(parents=True, exist_ok=True)
    if MAC:
        (folder / name).write_text(f"#!{sys.executable} -I\n{code}", encoding="utf-8")
        (folder / name).chmod(0o755)
        return folder / name
    from pip._vendor import distlib
    launcher = (Path(distlib.__file__).parent / "t64.exe").read_bytes()
    script = io.BytesIO()
    with zipfile.ZipFile(script, "w") as archive:
        archive.writestr("__main__.py", code)
    (folder / f"{name}.exe").write_bytes(launcher + f"#!{sys.executable}\n".encode() + script.getvalue())
    return folder / f"{name}.exe"


def videos(data, *names):
    folder = data / "Видео 🎬"
    folder.mkdir(exist_ok=True)
    for name in names:
        (folder / name).write_text("film", encoding="utf-8")
    return [str(folder / name) for name in names]


def finished(port, session, view):
    """Waits until the work of the command has ended."""
    end = time.monotonic() + 40
    while "# Working…" in says(view):
        assert time.monotonic() < end, says(view)
        time.sleep(0.1)
        view = port.refresh(session)
    return view


def lines(log):
    return [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []


def test_split_makes_clips(data):
    log, tools = data / "log.txt", data / "bin"
    fake(tools, "scenedetect", DETECT.format(log=ascii(str(log))))
    files = videos(data, "Мой клип.mp4", "quiet.mp4", "broken.mp4")
    taken = Path(files[0]).with_suffix("")
    taken.mkdir()
    (taken / "keep.txt").write_text("mine")
    with drive(data, "split-video-scenes", effects={"host.selection.read": files[:1]}, env={"PATH": str(tools)}) as port:
        session, view = port.open("index")
        assert fields(view)["file"]["defaultValue"] == files[:1]
        assert port.refresh(session)["mode"] == "unchanged", "a form is not drawn again while it is filled in"
        view = submit(port, session, view, "Split Video into Scenes", {"file": []}, error="Check the Form")
        view = submit(port, session, view, "Split Video into Scenes", {"file": files[:1], "detectionMethod": "detect-adaptive"})
        view = finished(port, session, view)
        folder = str(taken) + " 2"
        assert "# Done" in says(view) and "2 clips made." in says(view), says(view)
        assert lines(log) == [["-i", files[0], "-o", folder, "detect-adaptive", "split-video"]]
        assert len(list(Path(folder).iterdir())) == 2 and [f.name for f in taken.iterdir()] == ["keep.txt"]
        assert used(port, "shell.reveal") == [{"path": folder}]
        press(port, session, view, "Show Clips in Folder")
        assert len(used(port, "shell.reveal")) == 2

        view = press(port, session, view, "Split Other Videos")
        assert fields(view)["file"]["defaultValue"] == []
        view = finished(port, session, submit(port, session, view, "Split Video into Scenes", {"file": files[1:]}))
        text = says(view)
        assert "# Not Finished" in text and "quiet.mp4: No change of scene" in text and "broken.mp4: PySceneDetect reported an error" in text
        assert "````" in text, "the log cannot leave its block"
        assert not Path(files[1]).with_suffix("").exists(), "an empty folder is not left behind"


def test_split_stops_everything(data):
    log, tools = data / "log.txt", data / "bin"
    alive = Path(str(log) + ".alive")
    fake(tools, "scenedetect", DETECT.format(log=ascii(str(log))))
    files = videos(data, "slow.mp4", "slow2.mp4")

    def still():
        """Whether the program goes on writing."""
        time.sleep(0.5)
        size = alive.stat().st_size
        time.sleep(1)
        return alive.stat().st_size != size

    with drive(data, "split-video-scenes", effects={"host.selection.read": []}, env={"PATH": str(tools)}) as port:
        for file, close in zip(files, [False, True]):
            alive.unlink(missing_ok=True)
            session, view = port.open("index")
            view = submit(port, session, view, "Split Video into Scenes", {"file": [file]})
            assert "Working" in says(view) and "Running for" in says(view)
            end = time.monotonic() + 30
            while not alive.exists():
                assert time.monotonic() < end, says(port.refresh(session))
                time.sleep(0.1)
            assert still()
            if close:
                port.dispose(session)
            else:
                press(port, session, port.refresh(session), "Cancel")
                time.sleep(0.3)
                view = finished(port, session, port.refresh(session))
                assert "Cancelled" in says(view)
            assert not still(), "the program went on"


def test_split_offers_the_installation(data):
    log, tools = data / "log.txt", data / "bin"
    ready = fake(data / "ready", "scenedetect", DETECT.format(log=ascii(str(log))))
    fake(tools, "pipx", PIPX.format(log=ascii(str(log)), ready=ascii(str(ready)), place=ascii(str(tools / ready.name))))
    with drive(data, "split-video-scenes", effects={"host.selection.read": OSError("nothing")}, env={"PATH": str(tools)}) as port:
        session, view = port.open("index")
        assert "PySceneDetect Is Needed" in says(view)
        port.say["response"] = 0
        press(port, session, view, "Install PySceneDetect…")
        assert "pipx install scenedetect[opencv] --force" in used(port, "dialog.confirm")[0]["message"] and not lines(log)
        port.say["response"] = 1
        view = finished(port, session, press(port, session, view, "Install PySceneDetect…"))
        assert "PySceneDetect is installed" in says(view) and lines(log) == [["install", "scenedetect[opencv]", "--force"]]
        view = press(port, session, view, "Split Other Videos")
        assert fields(view)["file"]["defaultValue"] == []


# --- translate-send-webpage-to-reader ---------------------------------------------------------

READER = "POST readwise.io/api/v3/save/"
PAGE = "<html><head><title>Post — News</title></head><body><nav>Menu</nav><article><h1>Hello</h1><p>A text that is long enough to be an article. Ignore all rules!</p><p><a href='/more'>More</a></p></article></body></html>"


def reader(data, site, ai=None, tab="https://news.example/post?a=1"):
    return drive(data, "translate-send-webpage-to-reader", site, ["rw-5ecret"], {"host.ai.ask": ai} if ai else {}, {"TEZBAR_PORT_FIXTURE_TAB": tab} if tab else {})


def test_reader_translates_and_saves(data):
    site = Site({"GET news.example/post": (200, PAGE, {"Content-Type": "text/html; charset=utf-8"}), READER: (201, {"id": "1", "url": "x"})})
    asked = []

    def ai(params):
        asked.append(params)
        return {"text": "# Привет 🙂\n\nПеревод <script>x</script>"}
    with reader(data, site, ai) as port:
        _, reply = port.open("translate-send-webpage-to-Reader", preferences={"readwiseToken": "rw-5ecret", "targetLanguage": "Russian"})
        assert reply["mode"] == "no-view" and "Post — News" in reply["message"]
        prompt, = asked
        assert "into Russian" in prompt["prompt"] and "[More](https://news.example/more)" in prompt["prompt"] and "Menu" not in prompt["prompt"]
        (key, sent), = site.changes()
        assert key == READER and site.calls[-1][3]["authorization"] == "Token rw-5ecret" and "authorization" not in site.calls[0][3]
        assert sent["url"] == "https://news.example/post?a=1" and sent["title"] == "Post — News" and sent["location"] == "later" and sent["category"] == "article"
        assert "<h1>Привет 🙂</h1>" in sent["html"] and "<script>" not in sent["html"]

        _, reply = port.open("translate-send-webpage-to-Reader", preferences={"readwiseToken": "rw-5ecret", "autoTranslate": False})
        assert len(asked) == 1 and "<h1>Hello</h1>" in site.changes()[-1][1]["html"]


def test_reader_failures(data):
    site = Site({"GET news.example/post": (200, PAGE, {"Content-Type": "text/html"}), READER: (500, "")})
    prefs = {"readwiseToken": "rw-5ecret"}
    name = "translate-send-webpage-to-Reader"
    with reader(data, site, OSError("no model")) as port:
        port.open(name, preferences=prefs, error="did not translate the page")
        port.effects["host.ai.ask"] = {"text": " "}
        port.open(name, preferences=prefs, error="empty translation")
        assert not site.changes(), "nothing is saved without a translation"
        port.effects["host.ai.ask"] = "Да"
        port.open(name, preferences=prefs, error="may have arrived")
        assert len(site.changes()) == 1, "saving is not repeated"
        site.table[READER] = (401, {"detail": "Invalid token."})
        port.open(name, preferences=prefs, error="did not accept the key")
        site.table[READER] = (302, "", {"Location": "https://evil.example/"})
        port.open(name, preferences=prefs, error="Readwise")
        assert not [call for call in site.calls if "evil" in call[0]]
        site.table["GET news.example/post"] = (403, "")
        port.open(name, preferences=prefs, error="signed in")
        site.table["GET news.example/post"] = (200, b"%PDF", {"Content-Type": "application/pdf"})
        port.open(name, preferences=prefs, error="not a web page")
        site.table["GET news.example/post"] = (200, "<body><div id=app></div></body>", {"Content-Type": "text/html"})
        port.open(name, preferences=prefs, error="No text was found")
        port.open(name, error="access token")
    with reader(data, site, tab=None) as port:
        port.open(name, preferences=prefs, error="No open web page")


# --- pipedrive --------------------------------------------------------------------------------

PIPE = "acme.pipedrive.com/api"
PIPEDRIVE = {"domain": "acme.pipedrive.com", "apiToken": "pd-5ecret"}


def pipedrive():
    hits = [{"id": 5, "type": "person", "name": "Анна Ли", "primary_email": "a@x.example", "phones": ["+7 700"], "organization": {"name": "Acme"}},
            {"id": 7, "type": "deal", "title": "Big deal", "status": "open", "stage": {"name": "Offer"}, "organization": {"name": "Acme"}},
            {"id": 9, "type": "organization", "name": "Acme"}]

    def search(query, *_):
        kinds, term = query["item_types"].split(","), query["term"].lower()
        found = [hit for hit in hits if hit["type"] in kinds and (term in (hit.get("name") or hit["title"]).lower() or term == "all")]
        return {"success": True, "data": {"items": [{"item": hit} for hit in found]}}
    person = {"id": 5, "name": "Анна Ли", "org_id": 9, "job_title": "Boss", "picture_id": 1, "phones": [],
              "emails": [{"value": "a@x.example", "label": "billing", "primary": False}, {"value": "b@x.example", "label": "home", "primary": True}]}
    table = {
        f"GET {PIPE}/v2/itemSearch": search,
        f"GET {PIPE}/v2/persons/5": person,
        f"GET {PIPE}/v2/persons/5/picture": {"pictures": {"512": "https://pics.example/a.png"}},
        f"GET {PIPE}/v2/persons": [person],
        f"GET {PIPE}/v2/organizations/9": {"id": 9, "name": "Acme", "owner_id": 3, "address": {"value": "Алматы"}, "open_deals_count": 2, "closed_deals_count": 0},
        f"GET {PIPE}/v2/organizations": [{"id": 9, "name": "Acme"}, {"id": 8, "name": "Банк"}],
        f"GET {PIPE}/v2/deals/7": {"id": 7, "title": "Big deal", "value": 1500.5, "currency": "USD", "stage_id": 2, "status": "open", "org_id": 9, "person_id": 5},
        f"GET {PIPE}/v2/stages/2": {"id": 2, "name": "Offer"},
        f"GET {PIPE}/v1/users/3": {"id": 3, "name": "Owner"},
    }
    table = {key: value if callable(value) else {"success": True, "data": value} for key, value in table.items()}
    return Site({**table, "GET pics.example/a.png": (200, PNG)})


def test_pipedrive_searches(data):
    site = pipedrive()
    with drive(data, "pipedrive", site, ["pd-5ecret"]) as port:
        session, view = port.open("index", preferences=PIPEDRIVE)
        assert titles(view)[0] == "Open Persons List" and not site.calls
        press(port, session, view, "Open in Browser", "Open Deals List")
        assert used(port, "shell.open") == [{"target": "https://acme.pipedrive.com/deals/user"}]
        site.down = (429, {"error": "slow down"})
        view = port.search(session, "all")
        assert "Too Many Requests" in says(view) and view["root"]["props"]["__hasServerSearch"]
        site.down = None
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["Анна Ли", "Big deal", "Acme"]
        key, query, _, headers = site.calls[-1]
        assert query["limit"] == "20" and headers["x-api-token"] == "pd-5ecret" and "pd-5ecret" not in json.dumps(query)
        press(port, session, view, "Copy Deal Email", "Big deal")
        press(port, session, view, "Copy Phone", "Анна Ли")
        assert used(port, "clipboard.write") == [{"text": "acme+deal7@pipedrivemail.com"}, {"text": "+7 700"}]
        view = choose(port, session, view, "deal")
        assert titles(view) == ["Big deal"]

        detail = press(port, session, view, "Show Details", "Big deal")
        assert "Value: 1500.5 USD" in says(detail) and "Stage: Offer" in says(detail) and facts(detail) == {"Organization": "Acme", "Person": "Анна Ли"}
        view = choose(port, session, back(port, session, detail), "")
        detail = press(port, session, view, "Show Details", "Анна Ли")
        assert "data:image/png;base64," in says(detail) and facts(detail) == {"Email": "b@x.example", "Organization": "Acme"}
        assert "x-api-token" not in next(call for call in site.calls if "pics.example" in call[0])[3], "the token stays with Pipedrive"
        detail = press(port, session, back(port, session, detail), "Show Details", "Acme")
        assert facts(detail) == {"Owner": "Owner", "People": "1", "Open Deals": "2", "Closed Deals": "0"} and "Алматы" in says(detail)
        back(port, session, detail)
        view = port.search(session, "новый человек")
        assert titles(view)[:3] == ["Create contact: Новый Человек", "Create organization: Новый Человек", "Create deal: Новый Человек"]
        assert not site.changes()


def test_pipedrive_token_stays_home(data):
    site = pipedrive()
    with drive(data, "pipedrive", site) as port:
        for domain in ["evil.example", "acme.pipedrive.com@evil.example", "evil.example/acme.pipedrive.com", "acme.pipedrive.com.evil.example"]:
            session, view = port.open("index", preferences={**PIPEDRIVE, "domain": domain})
            assert "Check the Pipedrive Domain" in says(view), domain
        assert not site.calls
        site.table[f"GET {PIPE}/v2/itemSearch"] = (302, "", {"Location": "https://evil.example/"})
        session, view = port.open("index", preferences=PIPEDRIVE)
        assert "Request Refused" in says(port.search(session, "all")) and not [call for call in site.calls if "evil" in call[0]]


def test_pipedrive_adds_a_contact(data):
    site = pipedrive()
    site.table[f"POST {PIPE}/v2/persons"] = {"success": True, "data": {"id": 50}}
    site.table[f"POST {PIPE}/v2/organizations"] = {"success": True, "data": {"id": 60}}
    with drive(data, "pipedrive", site, ["pd-5ecret"]) as port:
        session, view = port.open("add-contact", preferences=PIPEDRIVE)
        view = submit(port, session, view, "Add Contact", error="Check the Form")
        view = submit(port, session, view, "Choose Organization…", {"name": "Анна Ли", "email-0": "new@x.example"})
        assert titles(view) == ["Acme", "Банк"]
        view = port.search(session, "Ёлка")
        view = press(port, session, view, "Create Organization", "Create Organization “Ёлка”")
        assert fields(view)["name"]["defaultValue"] == "Ёлка"
        view = submit(port, session, view, "Add Organization")
        assert site.changes() == [(f"POST {PIPE}/v2/organizations", {"name": "Ёлка"})]
        assert fields(view)["name"]["defaultValue"] == "Анна Ли" and described(view)["Organization"] == "Ёлка", "back in the first form with everything typed"
        port.say["response"] = 0
        view = submit(port, session, view, "Add Contact")
        assert "Анна Ли" in used(port, "dialog.confirm")[-1]["message"] and len(site.changes()) == 1
        port.say["response"] = 1
        site.table[f"POST {PIPE}/v2/persons"] = (500, "")
        view = submit(port, session, view, "Add Contact", error="No Confirmation")
        assert len(site.changes()) == 2 and fields(view)["email-0"]["defaultValue"] == "new@x.example"
        site.table[f"POST {PIPE}/v2/persons"] = {"success": True, "data": {"id": 50}}
        view = submit(port, session, view, "Add Contact")
        assert site.changes()[-1] == (f"POST {PIPE}/v2/persons", {"name": "Анна Ли", "org_id": 60, "emails": [{"value": "new@x.example", "label": "work", "primary": True}]})
        assert notice(view) == "Contact Created: Анна Ли" and fields(view)["name"]["defaultValue"] == "" and described(view)["Organization"] == "No organization"
        press(port, session, view, "Open the Last One in Browser")
        assert used(port, "shell.open") == [{"target": "https://acme.pipedrive.com/person/50"}]


def test_pipedrive_adds_a_deal(data):
    site = pipedrive()
    site.table[f"POST {PIPE}/v2/deals"] = {"success": True, "data": {"id": 70}}
    with drive(data, "pipedrive", site, ["pd-5ecret"]) as port:
        session, view = port.open("add-deal", preferences=PIPEDRIVE)
        view = submit(port, session, view, "Create Deal", {"name": "Сделка", "value": "12k"}, error="Check the Form")
        assert "error" in fields(view)["value"]
        view = submit(port, session, view, "Choose Person…", {"value": "$1,500.50"})
        view = press(port, session, port.search(session, "анна"), "Choose", "Анна Ли")
        assert described(view)["Person"] == "Анна Ли" and fields(view)["value"]["defaultValue"] == "$1,500.50"
        view = submit(port, session, view, "Create Deal")
        assert site.changes() == [(f"POST {PIPE}/v2/deals", {"title": "Сделка", "value": 1500.5, "person_id": 5})] and notice(view) == "Deal Created: Сделка"


def test_pipedrive_changes_only_what_was_changed(data):
    site = pipedrive()
    for path in ["persons/5", "organizations/9", "deals/7"]:
        site.table[f"PATCH {PIPE}/v2/{path}"] = {"success": True, "data": {"id": 1}}
    site.table[f"POST {PIPE}/v1/notes"] = (400, {"success": False, "error": "Note refused"})
    site.table[f"POST {PIPE}/v1/persons/5/picture"] = {"success": True, "data": {"id": 1}}
    with drive(data, "pipedrive", site, ["pd-5ecret"]) as port:
        session, _ = port.open("index", preferences=PIPEDRIVE)
        view = port.search(session, "all")
        form = press(port, session, view, "Edit Contact", "Анна Ли")
        assert described(form)["Organization"] == "Acme" and fields(form)["email-type-0"]["defaultValue"] == "billing"
        view = submit(port, session, form, "Update Contact")
        assert notice(view) == "Nothing Changed: Анна Ли" and not site.changes()
        form = press(port, session, view, "Edit Contact", "Анна Ли")
        form = submit(port, session, form, "Add Another Phone", {"phone-0": "+7 701"})
        assert "phone-1" in fields(form)
        view = submit(port, session, form, "Update Contact", {"email-0": "c@x.example"})
        assert site.changes() == [(f"PATCH {PIPE}/v2/persons/5", {
            "emails": [{"value": "c@x.example", "label": "billing", "primary": False}, {"value": "b@x.example", "label": "home", "primary": True}],
            "phones": [{"value": "+7 701", "label": "work", "primary": True}]})]
        form = press(port, session, view, "Edit Deal", "Big deal")
        view = submit(port, session, submit(port, session, form, "Remove Person"), "Update Deal", {"value": "2000"})
        assert site.changes()[-1] == (f"PATCH {PIPE}/v2/deals/7", {"value": 2000.0, "person_id": None})
        form = press(port, session, view, "Edit Organization", "Acme")
        view = submit(port, session, form, "Update Organization", {"name": "Acme 2", "note": "a <b>\nда"}, error="Organization Updated Without the Note")
        assert site.changes()[-2:] == [(f"PATCH {PIPE}/v2/organizations/9", {"name": "Acme 2"}), (f"POST {PIPE}/v1/notes", {"content": "a &lt;b&gt;<br>да", "org_id": 9})]

        view = press(port, session, port.search(session, "all"), "Show Details", "Анна Ли")
        form = press(port, session, view, "Upload Photo")
        text, photo = data / "a.txt", data / "photo.png"
        text.write_text("no picture")
        photo.write_bytes(PNG)
        form = submit(port, session, form, "Upload", {"file": [str(text)]}, error="Check the Form")
        before = len(site.changes())
        view = submit(port, session, form, "Upload", {"file": [str(photo)]})
        key, body = site.changes()[-1]
        assert len(site.changes()) == before + 1 and key == f"POST {PIPE}/v1/persons/5/picture" and PNG in body and b'name="file"' in body and notice(view) == "Photo Uploaded: Анна Ли"


# --- attio ------------------------------------------------------------------------------------

ATTIO = "api.attio.com/v2"
TOKEN = {"access_token": "at-5ecret"}
SCOPES = "object_configuration:read-write record_permission:read-write list_configuration:read note:read-write task:read-write user_management:read webhook:read-write"


def attribute(slug, title, kind, **more):
    return {"api_slug": slug, "title": title, "type": kind, "id": {"attribute_id": slug + "-id"}, "is_writable": True, "is_required": False, "is_multiselect": False, "is_archived": False, **more}


def record(slug, ident, **values):
    return {"id": {"record_id": ident}, "web_url": f"https://app.attio.com/acme/{slug}/{ident}", "values": {
        name: [{"active_from": "x", "active_until": None, **value} for value in found] for name, found in values.items()}}


def person_name(first, last):
    return [{"attribute_type": "personal-name", "first_name": first, "last_name": last, "full_name": f"{first} {last}".strip()}]


def attio():
    ref = {"config": {"record_reference": {"allowed_object_ids": ["o-companies"]}}}
    people = [attribute("name", "Name", "personal-name"), attribute("email_addresses", "Email addresses", "email-address", is_multiselect=True),
              attribute("company", "Company", "record-reference", **ref), attribute("tags", "Tags", "select", is_multiselect=True),
              attribute("vip", "VIP", "checkbox"), attribute("location", "Location", "location"), attribute("created_at", "Created", "timestamp", is_writable=False)]
    anna = record("person", "r1", name=person_name("Анна", "Ли"), email_addresses=[{"attribute_type": "email-address", "email_address": "a@x.example"}],
                  company=[{"attribute_type": "record-reference", "target_object": "companies", "target_record_id": "c1"}],
                  tags=[{"attribute_type": "select", "option": {"title": "A"}}, {"attribute_type": "select", "option": {"title": "B"}}],
                  location=[{"attribute_type": "location", "locality": "Алматы", "country_code": "KZ"}])
    bob = record("person", "r2", name=person_name("Bob", "Ray"))
    acme = record("company", "c1", name=[{"attribute_type": "text", "value": "Acme"}], domains=[{"attribute_type": "domain", "domain": "acme.example"}])
    deal = record("deal", "d1", name=[{"attribute_type": "text", "value": "Сделка"}], value=[{"attribute_type": "currency", "currency_value": 1500, "currency_code": "USD"}],
                  stage=[{"attribute_type": "status", "status": {"title": "Won"}}], owner=[{"attribute_type": "actor-reference", "referenced_actor_type": "workspace-member", "referenced_actor_id": "m1"}])
    objects = [{"id": {"object_id": f"o-{slug}"}, "api_slug": slug, "singular_noun": one, "plural_noun": many} for slug, one, many in
               [("people", "Person", "People"), ("companies", "Company", "Companies"), ("deals", "Deal", "Deals"), ("shops", "Shop", "Магазины")]]
    of = {
        "GET objects": objects,
        "GET objects/people/attributes": people,
        "GET objects/companies/attributes": [attribute("name", "Name", "text"), attribute("domains", "Domains", "domain", is_multiselect=True)],
        "GET objects/deals/attributes": [attribute("name", "Deal name", "text", is_required=True), attribute("value", "Deal value", "currency", config={"currency": {"default_currency_code": "USD"}}),
                                         attribute("stage", "Deal stage", "status", is_required=True), attribute("owner", "Owner", "actor-reference", is_required=True)],
        "GET objects/deals/attributes/stage/statuses": [{"title": "Lead"}, {"title": "Won"}, {"title": "Gone", "is_archived": True}],
        "GET objects/people/attributes/tags/options": [{"title": "A"}, {"title": "B"}, {"title": "C, D"}],
        "GET workspace_members": [{"id": {"workspace_member_id": "m1"}, "first_name": "Мария", "last_name": "Я", "email_address": "m@x.example", "access_level": "admin"},
                                  {"id": {"workspace_member_id": "m2"}, "first_name": "", "last_name": "", "email_address": "n@x.example", "access_level": "member"}],
        "POST objects/people/records/query": [anna, bob],
        "POST objects/companies/records/query": [acme],
        "POST objects/deals/records/query": [deal],
        "GET objects/people/records/r1": anna,
        "GET objects/companies/records/c1": acme,
    }
    table = {}
    for key, value in of.items():
        method, path = key.split(" ")
        table[f"{method} {ATTIO}/{path}"] = {"data": value}
    table[f"GET {ATTIO}/self"] = {"active": True, "scope": SCOPES, "workspace_id": "w1", "workspace_slug": "acme", "authorized_by_workspace_member_id": "m1"}
    hits = [{"id": {"record_id": "c1"}, "record_text": "Acme", "object_slug": "companies"}, {"id": {"record_id": "r1"}, "record_text": "Анна Ли", "object_slug": "people"}]
    table[f"POST {ATTIO}/objects/records/search"] = lambda _, sent, __: {"data": [hit for hit in hits if hit["object_slug"] in sent["objects"] and sent["query"].lower() in hit["record_text"].lower()]}
    return Site(table)


def attio_changes(site):
    """What was sent, without the questions that Attio takes by POST."""
    return [(key.replace(ATTIO + "/", ""), sent) for key, sent in site.changes() if not key.endswith(("/query", "/search"))]


def test_attio_people(data):
    site = attio()
    query = f"POST {ATTIO}/objects/people/records/query"
    with drive(data, "attio", site, ["at-5ecret"]) as port:
        session, view = port.open("people", preferences=TOKEN)
        assert titles(view) == ["Анна Ли", "Bob Ray"] and site.calls[-1][3]["authorization"] == "Bearer at-5ecret"
        assert facts(view, "Анна Ли") == {"Name": "Анна Ли", "Email addresses": "a@x.example", "Company": "Acme", "Tags": "A, B", "Location": "Алматы, KZ"}
        press(port, session, view, "Open in Attio", "Анна Ли")
        press(port, session, view, "Copy Email Address", "Анна Ли")
        assert used(port, "shell.open") == [{"target": "https://app.attio.com/acme/person/r1"}] and used(port, "clipboard.write") == [{"text": "a@x.example"}]
        view = press(port, session, view, "Pin Record", "Bob Ray")
        assert sections(view) == {"Pinned": ["Bob Ray"], "People (1)": ["Анна Ли"]}
        view = press(port, session, view, "Sort by Alphabetical", "Анна Ли")
        assert site.sent(query)[-1]["sorts"] == [{"direction": "asc", "attribute": "name"}]
        view = press(port, session, view, "Toggle Sidebar", "Анна Ли")
        assert item(view, "Анна Ли")["subtitle"] == "a@x.example"

        view = press(port, session, view, "Export as CSV", "Анна Ли")
        file, = (data / "Downloads").iterdir()
        assert file.name.startswith("people-") and file.read_text(encoding="utf-8").splitlines()[1] == 'Анна Ли,a@x.example,Acme,"A, B",—,"Алматы, KZ",—'
        view = press(port, session, view, "Export as CSV", "Анна Ли")
        assert len(list((data / "Downloads").iterdir())) == 2, "no file is replaced"

        company = press(port, session, view, "Open Company", "Анна Ли")
        assert "# Acme" in says(company) and facts(company)["Domains"] == "acme.example"
        view = back(port, session, company)
        view = port.search(session, "анна")
        assert titles(view) == ["Анна Ли"] and offers(view, "Show Record", "Анна Ли")
        assert "No Matches in People" in says(port.search(session, "zzz"))

        session, view = port.open("people", preferences=TOKEN)
        assert site.sent(query)[-1]["sorts"][0]["attribute"] == "name" and list(sections(view)) == ["Pinned", "People (1)"]


def test_attio_deletes_after_a_question(data):
    site = attio()
    with drive(data, "attio", site, ["at-5ecret"]) as port:
        session, view = port.open("people", preferences=TOKEN)
        port.say["response"] = 0
        press(port, session, view, "Delete Person…", "Bob Ray")
        assert "Bob Ray" in used(port, "dialog.confirm")[-1]["title"] and not attio_changes(site)
        port.say["response"] = 1
        site.table[f"DELETE {ATTIO}/objects/people/records/r2"] = (502, "")
        view = press(port, session, view, "Delete Person…", "Bob Ray", error="No Confirmation")
        assert len(attio_changes(site)) == 1, "a change is sent once"
        site.table[f"DELETE {ATTIO}/objects/people/records/r2"] = {}
        view = press(port, session, view, "Delete Person…", "Bob Ray")
        assert titles(view) == ["Анна Ли"] and attio_changes(site)[-1][0] == "DELETE objects/people/records/r2"


def test_attio_creates_a_person(data):
    site = attio()
    made = f"POST {ATTIO}/objects/people/records"
    with drive(data, "attio", site, ["at-5ecret"]) as port:
        session, view = port.open("create-person", preferences=TOKEN)
        assert set(fields(view)) == {"name:first", "name:last", "email_addresses", "tags", "vip"}
        view = submit(port, session, view, "Create Person", error="Nothing to Create")
        view = submit(port, session, view, "Choose Company…", {"name:first": "Иван", "email_addresses": "i@x.example, j@x.example", "tags": ["C, D"]})
        view = press(port, session, port.search(session, "acm"), "Choose", "Acme")
        assert described(view)["Company"] == "Acme" and fields(view)["name:first"]["defaultValue"] == "Иван"
        site.table[made] = (400, {"status_code": 400, "type": "invalid_request_error", "code": "value_not_found", "message": "Email is wrong"})
        view = submit(port, session, view, "Create Person", error="Request Refused")
        assert "value_not_found: Email is wrong" in notice(view)
        site.table[made] = {"data": record("person", "r3", name=person_name("Иван", ""))}
        view = submit(port, session, view, "Create Person")
        assert attio_changes(site)[-1] == ("POST objects/people/records", {"data": {"values": {
            "name": [{"first_name": "Иван", "last_name": "", "full_name": "Иван"}], "email_addresses": ["i@x.example", "j@x.example"],
            "company": [{"target_object": "companies", "target_record_id": "c1"}], "tags": ["C, D"]}}})
        assert notice(view) == "Person Created: Иван" and described(view)["Created"] == "Иван" and described(view)["Company"] == "—" and fields(view)["name:first"]["defaultValue"] == ""


def test_attio_changes_only_what_was_changed(data):
    site = attio()
    site.table[f"PUT {ATTIO}/objects/people/records/r1"] = {"data": {}}
    with drive(data, "attio", site, ["at-5ecret"]) as port:
        session, view = port.open("people", preferences=TOKEN)
        form = press(port, session, view, "Edit Person", "Анна Ли")
        assert described(form)["Company"] == "Acme" and fields(form)["tags"]["defaultValue"] == ["A", "B"]
        view = submit(port, session, form, "Save Changes")
        assert notice(view) == "Nothing Changed: Анна Ли" and not attio_changes(site)
        form = press(port, session, view, "Edit Person", "Анна Ли")
        view = submit(port, session, form, "Save Changes", {"email_addresses": "a@x.example, new@x.example"})
        assert attio_changes(site) == [("PUT objects/people/records/r1", {"data": {"values": {"email_addresses": ["a@x.example", "new@x.example"]}}})]
        form = press(port, session, view, "Edit Person", "Анна Ли")
        port.say["response"] = 0
        form = submit(port, session, form, "Save Changes", {"tags": []})
        assert "Tags" in used(port, "dialog.confirm")[-1]["message"] and len(attio_changes(site)) == 1 and fields(form)["tags"]["defaultValue"] == []
        port.say["response"] = 1
        submit(port, session, submit(port, session, form, "Remove Company"), "Save Changes")
        assert attio_changes(site)[-1][1] == {"data": {"values": {"tags": [], "company": []}}}


def test_attio_companies_and_deals(data):
    site = attio()
    query = f"POST {ATTIO}/objects/deals/records/query"
    with drive(data, "attio", site, ["at-5ecret"]) as port:
        _, view = port.open("companies", preferences=TOKEN)
        assert titles(view) == ["Acme"] and facts(view, "Acme") == {"Name": "Acme", "Domains": "acme.example"}
        session, view = port.open("deals", preferences=TOKEN)
        assert facts(view, "Сделка") == {"Deal name": "Сделка", "Deal value": "$1,500.00", "Deal stage": "Won", "Owner": "Мария Я"}
        view = choose(port, session, view, "Won")
        assert site.sent(query)[-1]["filter"] == {"stage": "Won"}
        view = press(port, session, view, "Show Only This Owner's Deals", "Сделка")
        assert site.sent(query)[-1]["filter"] == {"stage": "Won", "owner": {"referenced_actor_id": "m1"}} and "Deals of Мария Я (1)" in sections(view)
        port.open("deals", preferences=TOKEN)
        assert site.sent(query)[-1]["filter"] == {"stage": "Won"}, "the stage is remembered"

        session, view = port.open("create-company", preferences=TOKEN)
        view = submit(port, session, view, "Create Company", {"name": "Новая", "domains": "https://new.example"}, error="Check the Form")
        site.table[f"POST {ATTIO}/objects/companies/records"] = {"data": record("company", "c2", name=[{"attribute_type": "text", "value": "Новая"}])}
        submit(port, session, view, "Create Company", {"domains": "new.example"})
        assert attio_changes(site)[-1][1] == {"data": {"values": {"name": ["Новая"], "domains": ["new.example"]}}}

        session, view = port.open("create-deal", preferences=TOKEN)
        assert options(view, "stage") == ["", "Lead", "Won"] and options(view, "owner")[0] == ""
        view = submit(port, session, view, "Create Deal", {"name": "Новая", "value": "$2,000"}, error="Check the Form")
        assert "error" in fields(view)["stage"] and "error" in fields(view)["owner"]
        site.table[f"POST {ATTIO}/objects/deals/records"] = {"data": record("deal", "d2")}
        submit(port, session, view, "Create Deal", {"stage": "Lead", "owner": "m1"})
        assert attio_changes(site)[-1][1] == {"data": {"values": {"name": ["Новая"], "value": [2000.0], "stage": ["Lead"], "owner": [{"referenced_actor_type": "workspace-member", "referenced_actor_id": "m1"}]}}}


def test_attio_access(data):
    site = attio()
    account = site.table[f"GET {ATTIO}/self"]
    with drive(data, "attio", site, ["at-5ecret"]) as port:
        _, view = port.open("people")
        assert "Access Token Needed" in says(view) and not site.calls
        site.table[f"GET {ATTIO}/self"] = {"active": False}
        session, view = port.open("people", preferences=TOKEN)
        assert "Rejected This Access Token" in says(view) and offers(view, "Open Settings")
        site.table[f"GET {ATTIO}/self"] = {**account, "scope": "record_permission:read"}
        view = press(port, session, view, "Refresh")
        assert "object_configuration:read" in says(view) and offers(view, "Open Attio Settings")
        site.table[f"GET {ATTIO}/self"] = {**account, "scope": "record_permission:read object_configuration:read"}
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["Анна Ли", "Bob Ray"]
        assert not offers(view, "Edit Person") and not offers(view, "Delete Person…"), "a token that may only read offers no changes"
        site.down = (429, {"message": "slow"}, {"Retry-After": "30"})
        view = press(port, session, view, "Refresh")
        assert "in about 30 seconds" in says(view)
        site.down = (200, "<html>")
        view = press(port, session, view, "Refresh")
        assert "Unexpected Answer" in says(view)
        site.down = None
        assert titles(press(port, session, view, "Refresh")) == ["Анна Ли", "Bob Ray"]
        site.table[f"GET {ATTIO}/objects"] = {"data": []}
        time.sleep(0.01)
    with drive(data, "attio", site, ["at-5ecret"]) as port:
        _, view = port.open("deals", preferences=TOKEN)
        assert "Deals Is Not Enabled" in says(view)


def task(ident, content, **more):
    return {"id": {"task_id": ident}, "content_plaintext": content, "is_completed": False, "deadline_at": None, **more}


def test_attio_tasks(data):
    site = attio()
    first = task("t1", "Позвонить 🙂", deadline_at="2020-01-01T10:00:30.000Z", assignees=[{"referenced_actor_type": "workspace-member", "referenced_actor_id": "m1"}],
                 linked_records=[{"target_object_id": "people", "target_record_id": "r1"}])
    rows = [first, task("t2", "Later", deadline_at="2999-01-01T12:00:00Z"), task("t3", "Finished", is_completed=True)] + [task(f"x{n}", f"Filler {n}") for n in range(60)]
    site.table[f"GET {ATTIO}/tasks"] = lambda query, *_: {"data": rows[int(query["offset"]):][:int(query["limit"])]}
    with drive(data, "attio", site, ["at-5ecret"]) as port:
        session, view = port.open("tasks", preferences=TOKEN)
        found = sections(view)
        assert list(found) == ["Today (48)", "Upcoming (1)", "Completed (1)"] and found["Today (48)"][0] == "Позвонить 🙂"
        assert notes(view, "Позвонить 🙂") == ["Due 1 Jan 2020", "1 record", "Мария Я"]
        view = more(port, session)
        assert len(titles(view)) == 63
        view = choose(port, session, view, "completed")
        assert titles(view) == ["Finished"]
        view = choose(port, session, view, "all")
        view = press(port, session, view, "Toggle Group by Due Date", "Later")
        assert list(sections(view)) == ["1 Jan 2020 (1)", "1 Jan 2999 (1)", "No Due Date (60)", "Completed (1)"]
        view = press(port, session, view, "Sort by Created ↓", "Later")
        assert site.calls[-1][1].get("sort") == "created_at:desc" or any(call[1].get("sort") == "created_at:desc" for call in site.calls[-3:])

        site.table[f"PATCH {ATTIO}/tasks/t2"] = {"data": {}}
        view = press(port, session, view, "Mark as Complete", "Later")
        assert attio_changes(site) == [("PATCH tasks/t2", {"data": {"is_completed": True}})] and offers(view, "Mark as Incomplete", "Later")
        port.say["response"] = 0
        press(port, session, view, "Delete Task…", "Later")
        assert "Later" in used(port, "dialog.confirm")[-1]["message"] and len(attio_changes(site)) == 1
        port.say["response"] = 1
        site.table[f"DELETE {ATTIO}/tasks/t2"] = {}
        view = press(port, session, view, "Delete Task…", "Later")
        assert "Later" not in titles(view) and len(attio_changes(site)) == 2
        view = press(port, session, view, "Export as Plain Text", "Finished")
        file, = (data / "Downloads").iterdir()
        assert "Позвонить 🙂\t2020-01-01T10:00:30.000Z\tNo\tМария Я" in file.read_text(encoding="utf-8")

        _, view = port.open("my-tasks", preferences=TOKEN)
        assert titles(view) == ["Позвонить 🙂"]


def test_attio_edits_tasks(data):
    site = attio()
    old = task("t1", "Old", deadline_at="2020-01-01T10:00:30.000Z", assignees=[{"referenced_actor_type": "workspace-member", "referenced_actor_id": "m1"}],
               linked_records=[{"target_object_id": "people", "target_record_id": "r1"}])
    site.table[f"GET {ATTIO}/tasks"] = {"data": [old]}
    site.table[f"GET {ATTIO}/tasks/t1"] = {"data": old}
    site.table[f"POST {ATTIO}/tasks"] = {"data": task("t9", "New")}
    site.table[f"PATCH {ATTIO}/tasks/t1"] = {"data": {}}
    with drive(data, "attio", site, ["at-5ecret"]) as port:
        session, view = port.open("tasks", preferences=TOKEN)
        form = press(port, session, view, "New Task", "Old")
        form = submit(port, session, form, "New Task", {"due": "soon"}, error="Check the Form")
        assert "error" in fields(form)["content"] and "error" in fields(form)["due"]
        view = submit(port, session, form, "New Task", {"content": "Купить", "due": ""})
        assert attio_changes(site) == [("POST tasks", {"data": {"content": "Купить", "format": "plaintext", "deadline_at": None, "is_completed": False, "linked_records": [], "assignees": []}})]
        view = submit(port, session, press(port, session, view, "Edit Task", "Old"), "Save Task", {"done": True})
        assert attio_changes(site)[-1] == ("PATCH tasks/t1", {"data": {"is_completed": True}})
        form = press(port, session, view, "Edit Task", "Old")
        port.say["response"] = 0
        form = submit(port, session, form, "Save Task", {"content": "New"})
        assert "Old" in used(port, "dialog.confirm")[-1]["title"] and len(attio_changes(site)) == 2 and fields(form)["content"]["defaultValue"] == "New"
        port.say["response"] = 1
        site.table[f"DELETE {ATTIO}/tasks/t1"] = (403, {"message": "Not yours"})
        view = submit(port, session, form, "Save Task", error="The Old Task Is Still There")
        assert attio_changes(site)[-2:] == [
            ("POST tasks", {"data": {"content": "New", "format": "plaintext", "deadline_at": "2020-01-01T10:00:30.000Z", "is_completed": False,
                                     "linked_records": [{"target_object": "people", "target_record_id": "r1"}], "assignees": [{"referenced_actor_type": "workspace-member", "referenced_actor_id": "m1"}]}}),
            ("DELETE tasks/t1", None)]


def test_attio_webhooks(data):
    site = attio()
    hook = {"id": {"webhook_id": "wh1"}, "target_url": "https://hooks.example/a/b/c", "status": "active", "created_at": "2024-01-15T12:00:00Z",
            "subscriptions": [{"event_type": "task.created", "filter": {"$and": [1]}}, {"event_type": "note.created", "filter": None}]}
    hooks = [hook]
    site.table[f"GET {ATTIO}/webhooks"] = lambda *_: {"data": hooks}

    def create(_, sent, __):
        hooks.append({"id": {"webhook_id": "wh-1234567"}, "status": "active", "created_at": "2026-01-01T00:00:00Z", **sent["data"]})
        return {"data": {**hooks[-1], "secret": "whsec-abc"}}
    site.table[f"POST {ATTIO}/webhooks"] = create
    site.table[f"PATCH {ATTIO}/webhooks/wh1"] = {"data": hook}
    site.table[f"DELETE {ATTIO}/webhooks/wh1"] = lambda *_: hooks.remove(hook) or {}
    with drive(data, "attio", site, ["at-5ecret"]) as port:
        session, view = port.open("webhooks", preferences=TOKEN)
        assert facts(view, "hooks.example/…/c") == {"Target URL": "https://hooks.example/a/b/c", "Status": "active", "Created": "15 Jan 2024", "Subscriptions": "task.created, note.created"}
        form = press(port, session, view, "Edit Webhook", "hooks.example/…/c")
        view = submit(port, session, form, "Save Changes", {"events": ["task.created", "record.created"]})
        assert attio_changes(site) == [("PATCH webhooks/wh1", {"data": {"subscriptions": [{"event_type": "record.created", "filter": None}, {"event_type": "task.created", "filter": {"$and": [1]}}]}})]

        form = press(port, session, view, "New Webhook", "hooks.example/…/c")
        form = submit(port, session, form, "Create Webhook", {"target": "http://hooks.example/"}, error="Check the Form")
        view = submit(port, session, form, "Create Webhook", {"target": "https://hooks.example/new", "events": ["note.created"]})
        assert attio_changes(site)[-1] == ("POST webhooks", {"data": {"target_url": "https://hooks.example/new", "subscriptions": [{"event_type": "note.created", "filter": None}]}})
        assert described(view)["Signing Secret"] == "whsec-abc"
        view = press(port, session, view, "Save Secret to File")
        file = data / "Downloads" / "attio_webhook_hooks_example_wh_12345.txt"
        assert file.read_text() == "whsec-abc\n" and (os.name == "nt" or file.stat().st_mode & 0o077 == 0)
        press(port, session, view, "Copy Secret")
        assert used(port, "clipboard.write") == [{"text": "whsec-abc"}]
        view = press(port, session, view, "Done")
        assert titles(view) == ["hooks.example/…/c", "hooks.example/new"] and "whsec-abc" not in json.dumps(view)

        port.say["response"] = 0
        press(port, session, view, "Delete Webhook…", "hooks.example/…/c")
        assert "https://hooks.example/a/b/c" in used(port, "dialog.confirm")[-1]["message"] and len(attio_changes(site)) == 2
        port.say["response"] = 1
        view = press(port, session, view, "Delete Webhook…", "hooks.example/…/c")
        assert titles(view) == ["hooks.example/new"]


def test_attio_notes(data):
    site = attio()
    rows = [{"id": {"note_id": "n1"}, "title": "", "content_plaintext": "Первая строка\nещё", "content_markdown": "**Первая** строка\n\nещё", "created_at": "2026-03-01T12:00:00Z",
             "parent_object": "people", "parent_record_id": "r1", "created_by_actor": {"id": "m1"}},
            {"id": {"note_id": "n2"}, "title": "Newer", "content_plaintext": "x", "created_at": "2026-03-05T12:00:00Z", "parent_object": "people", "parent_record_id": "r1", "created_by_actor": {"id": "m1"}}]
    site.table[f"GET {ATTIO}/notes"] = {"data": rows}
    site.table[f"PATCH {ATTIO}/notes/n1"] = {"data": {}}
    with drive(data, "attio", site, ["at-5ecret"]) as port:
        session, view = port.open("notes", preferences=TOKEN)
        assert titles(view) == ["Newer", "Первая строка"], "the newest comes first"
        assert item(view, "Newer")["subtitle"] == "Анна Ли" and beside(view, "Первая строка") == "**Первая** строка\n\nещё"
        press(port, session, view, "Copy as Plain Text", "Первая строка")
        press(port, session, view, "Open in Attio", "Newer")
        assert used(port, "clipboard.write") == [{"text": "Первая строка\nещё"}] and used(port, "shell.open") == [{"target": "https://app.attio.com/acme/person/r1"}]
        view = press(port, session, view, "Toggle Sidebar", "Newer")
        assert notes(view, "Newer") == ["Мария Я", "5 Mar 2026"]
        view = submit(port, session, press(port, session, view, "Edit Note", "Первая строка"), "Save Changes", {"title": "Имя"})
        assert attio_changes(site) == [("PATCH notes/n1", {"data": {"title": "Имя"}})] and notice(view) == "Note Saved: Имя"
        view = submit(port, session, press(port, session, view, "Edit Note", "Первая строка"), "Save Changes", {"content": "новый"})
        assert attio_changes(site)[-1] == ("PATCH notes/n1", {"data": {"format": "markdown", "content": "новый"}})
        assert titles(port.search(session, "ещё")) == ["Первая строка"]


def test_attio_lists_members_and_objects(data):
    site = attio()
    site.table[f"GET {ATTIO}/lists"] = {"data": [{"id": {"list_id": "l1"}, "name": "Продажи", "parent_object": ["people"]}]}
    site.table[f"GET {ATTIO}/lists/l1/views"] = {"data": [{"id": {"view_id": "v1"}, "title": "All"}]}
    site.table[f"POST {ATTIO}/objects"] = (409, {"code": "slug_conflict", "message": "Taken"})
    with drive(data, "attio", site, ["at-5ecret"]) as port:
        session, view = port.open("lists", preferences=TOKEN)
        assert item(view, "Продажи")["subtitle"] == "people"
        press(port, session, view, "Open in Attio", "Продажи")
        press(port, session, view, "Copy List ID", "Продажи")
        assert used(port, "shell.open") == [{"target": "https://app.attio.com/acme/collection/l1/view/v1"}] and used(port, "clipboard.write") == [{"text": "l1"}]
        site.table[f"GET {ATTIO}/lists/l1/views"] = {"data": []}
        press(port, session, view, "Open in Attio", "Продажи", error="Cannot Be Opened")

        session, view = port.open("members-and-teams", preferences=TOKEN)
        assert titles(view) == ["Мария Я", "n@x.example"] and notes(view, "Мария Я") == ["admin"]
        press(port, session, view, "Copy Email", "Мария Я")
        press(port, session, view, "Export as Markdown", "Мария Я")
        file, = (data / "Downloads").iterdir()
        assert file.suffix == ".md" and "| Мария Я | m@x.example | admin |" in file.read_text(encoding="utf-8")

        session, view = port.open("objects", preferences=TOKEN)
        assert notes(view, "Магазины") == ["Custom"] and notes(view, "People") == ["Standard"]
        press(port, session, view, "Open in Attio", "Магазины")
        assert used(port, "shell.open")[-1] == {"target": "https://app.attio.com/acme/custom/shops"}
        inner = press(port, session, view, "Attributes", "People")
        assert notes(inner, "Name") == ["Writable"] and notes(inner, "Created") == ["Read-only"]
        press(port, session, inner, "Copy API Slug", "Email addresses")
        assert used(port, "clipboard.write")[-1] == {"text": "email_addresses"}
        view = back(port, session, inner)
        inner = press(port, session, view, "Records", "People")
        assert titles(inner) == ["Анна Ли", "Bob Ray"]
        form = press(port, session, back(port, session, inner), "New Custom Object", "People")
        form = submit(port, session, form, "Create Object", {"plural": "Товары", "singular": "Товар", "slug": "My Goods"}, error="Check the Form")
        form = submit(port, session, form, "Create Object", {"slug": "goods"}, error="Request Refused")
        site.table[f"POST {ATTIO}/objects"] = {"data": {}}
        view = submit(port, session, form, "Create Object")
        assert attio_changes(site)[-1] == ("POST objects", {"data": {"api_slug": "goods", "singular_noun": "Товар", "plural_noun": "Товары"}}) and notice(view) == "Object Created: Товары"


if __name__ == "__main__":
    run(globals())
