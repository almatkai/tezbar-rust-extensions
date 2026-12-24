"""Protocol tests for the names-packages lane. Run through tools/verify.py.

Every web request goes to a local server, every classic DNS question to a local socket and every
change of the hosts file to a file in the test folder.
"""
import base64
from contextlib import contextmanager
import hashlib
import io
import json
import os
from pathlib import Path
import socket
import stat
import struct
import sys
import tarfile
from threading import Thread
from urllib.parse import parse_qsl

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web, windows_only  # noqa: E402

BINS = sys.argv[1]


class Site:
    """Answers by "METHOD host/path": JSON data, a finished (status, body[, headers]), or a
    function of the query and the body. `down` is a status for every request."""

    def __init__(self, table):
        self.table, self.down, self.asked = table, None, []

    def __call__(self, method, host, path, query, headers, body):
        key, query = f"{method} {host}{path}", dict(parse_qsl(query, keep_blank_values=True))
        self.asked.append((key, query, {k.lower(): v for k, v in headers.items()}, body))
        if self.down:
            return self.down, "down"
        answer = self.table.get(key)
        if callable(answer):
            answer = answer(query, body)
        if answer is None:
            return 404, {"error": f"no {key}"}
        return answer if isinstance(answer, tuple) else (200, answer)


@contextmanager
def drive(data, slug, site=lambda *_: (500, ""), secrets=(), env=None, effects=None):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret
    may be in a view, a host call or a file."""
    say = {"response": 1}
    host = {"host.shell.open": True, "host.clipboard.write": True, "host.settings.open": True,
            "host.dialog.confirm": lambda _: dict(say), **(effects or {})}
    with web(site) as (origin, _), Port(BINS, LANE, slug, data, host, origin, env) as port:
        port.say, port.replies, inner = say, [], port.request

        def request(*args, **params):
            reply = inner(*args, **params)
            port.replies.append(reply)
            return reply

        port.request = request
        yield port
        shown = json.dumps([port.replies, port.calls, port.events], ensure_ascii=False)
        stored = b"".join(f.read_bytes() for f in Path(data).rglob("*") if f.is_file())
        for secret in secrets:
            assert secret not in shown, "A secret is visible"
            assert secret.encode() not in stored, "A secret is stored"


def props(view):
    return view["root"]["props"]


def shown(view):
    return json.dumps(view["root"], ensure_ascii=False).replace("\\\\", "")


def markdown(view):
    return props(view)["markdown"].replace("\\", "")


def row(view, title):
    found = [p for p in items(view) if p["title"] == title]
    assert found, f"No {title!r} in {titles(view)}"
    return found[0]


def press(port, session, view, title, item=None, /, *, error=None, **values):
    return port.act(session, action(view, title, row(view, item) if item else None), error=error, **values)


def sections(view):
    return {n["props"]["title"]: [c["props"]["title"] for c in n["children"]]
            for n in nodes(view["root"]) if n["type"] == "List.Section"}


def notes(item):
    return [a["text"] for a in item["accessories"]]


def empty(view):
    found = items(view, "List.EmptyView")
    assert found, titles(view)
    return found[0]


def choose(port, session, view, value):
    """Picks `value` in the dropdown of the search bar."""
    dropdown = props(view)["searchBarAccessory"]
    assert value in [o["props"]["value"] for o in dropdown["children"]], dropdown
    return port.act(session, dropdown["props"]["actionId"], value=value)


def back(port, session, view):
    return port.act(session, props(view)["backActionId"])


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def notice(reply, style="success"):
    effect = reply["effects"][0]
    assert effect.get("style", "success") == style, effect
    return effect["title"]


def fields(view):
    return {n["props"]["id"]: n["props"] for n in view["root"]["children"] if "id" in n["props"]}


def copied(port):
    method, params = port.calls[-1]
    assert method == "host.clipboard.write", port.calls[-1]
    return params["text"]


def opened(port):
    method, params = port.calls[-1]
    assert method == "host.shell.open", port.calls[-1]
    return params["target"]


# --- cdnjs ----------------------------------------------------------------------------------

def libraries(query, _):
    if query["search"] == "zzz":
        return {"results": [], "total": 0}
    if query["search"] == "odd":
        return {"error": True, "status": 400, "message": "Bad *search*"}
    return {"results": [
        {"name": "jquery", "latest": "https://cdnjs.cloudflare.com/jquery.min.js", "description": "DOM [x](y)",
         "keywords": ["dom", "ajax"], "github": {"user": "jquery", "repo": "jquery", "stargazers_count": 60101}},
        {"name": "библиотека", "latest": "javascript:alert(1)", "description": None, "keywords": None, "github": None},
        {"name": "third", "latest": "https://cdnjs.cloudflare.com/3.js"}]}


def test_cdnjs(data):
    site = Site({"GET api.cdnjs.com/libraries": libraries})
    with drive(data, "cdnjs", site) as port:
        session, view = port.open("search-libraries", arguments={"library": " jquery "}, preferences={"limit": "2"})
        assert props(view)["searchText"] == "jquery", props(view)
        assert (site.asked[0][1]["search"], site.asked[0][1]["limit"]) == ("jquery", "2"), site.asked
        assert titles(view) == ["jquery", "библиотека"], "The limit is applied"
        text = shown(view)
        assert "60,101" in text and "https://github.com/jquery/jquery" in text and "javascript:" not in text, text
        press(port, session, view, "Copy Latest URL", "jquery")
        assert copied(port) == "https://cdnjs.cloudflare.com/jquery.min.js"
        press(port, session, view, "Open Latest URL", "jquery")
        assert opened(port) == "https://cdnjs.cloudflare.com/jquery.min.js"
        assert row(view, "jquery")["actionIds"][0] == action(view, "Copy Latest URL")
        view = port.search(session, "zzz")
        assert empty(view)["title"] == "No Libraries Found"
        assert "Bad *search*" in shown(port.search(session, "odd"))
        site.down = 503
        view = port.search(session, "react 😀")
        assert "503" in empty(view)["description"], view
        site.down = None
        view = press(port, session, view, "Try Again")
        assert site.asked[-1][1]["search"] == "react 😀" and len(titles(view)) == 2
        site.table["GET api.cdnjs.com/libraries"] = (200, "<html>")
        view = press(port, session, view, "Refresh")
        assert "invalid JSON" in empty(view)["description"], view
        site.table["GET api.cdnjs.com/libraries"] = (429, "")
        assert "rate limiting" in empty(press(port, session, view, "Try Again"))["description"]


# --- npm-claimer ----------------------------------------------------------------------------

TOKEN = "npm_s3cretTokenValue"


def test_npm_claimer_publishes_once_after_a_question(data):
    site = Site({"PUT registry.npmjs.org/@me%2fnew-one": (201, {"success": True})})
    with drive(data, "npm-claimer", site, [TOKEN]) as port:
        session, view = port.open("claim-npm-package", preferences={"npmToken": TOKEN})
        assert list(fields(view)) == ["packageName", "otp"]
        site.table["HEAD registry.npmjs.org/taken"] = (200, "")
        for name, said in [("", "Enter a package name"), ("Моё Имя", "lowercase"), ("taken", "already taken")]:
            view = press(port, session, view, "Claim Package", packageName=name, otp="")
            assert said in notice(view, "failure") and said in fields(view)["packageName"]["error"], view
            assert fields(view)["packageName"]["defaultValue"] == name
        port.say["response"] = 0
        reply = press(port, session, view, "Claim Package", packageName="@me/new-one", otp="123 456")
        assert reply["mode"] == "unchanged" and "@me/new-one" in port.calls[-1][1]["title"], (reply, port.calls)
        assert all(not key.startswith("PUT") for key, *_ in site.asked), "Refused, but published"
        port.say["response"] = 1
        view = press(port, session, view, "Claim Package", packageName="@me/new-one", otp="123 456")
        puts = [a for a in site.asked if a[0].startswith("PUT")]
        assert len(puts) == 1, puts
        _, _, headers, body = puts[0]
        assert (headers["authorization"], headers["npm-otp"]) == (f"Bearer {TOKEN}", "123456"), headers
        sent = json.loads(body)
        assert (sent["name"], sent["access"], sent["dist-tags"]) == ("@me/new-one", "public", {"reserved": "0.0.1-alpha.1"})
        (attachment,), (version,) = sent["_attachments"].values(), sent["versions"].values()
        archive = base64.b64decode(attachment["data"])
        assert len(archive) == attachment["length"]
        assert version["dist"]["shasum"] == hashlib.sha1(archive).hexdigest()
        assert version["dist"]["integrity"] == "sha512-" + base64.b64encode(hashlib.sha512(archive).digest()).decode()
        with tarfile.open(fileobj=io.BytesIO(archive), mode="r:gz") as tar:
            assert tar.getnames() == ["package/package.json", "package/index.js"], tar.getnames()
            package = json.load(tar.extractfile("package/package.json"))
        assert (package["name"], package["version"], package["license"]) == ("@me/new-one", "0.0.1-alpha.1", "MIT")
        assert "@me/new-one is yours" in markdown(view), view
        press(port, session, view, "Open on npm")
        assert opened(port) == "https://www.npmjs.com/package/@me/new-one"
        view = press(port, session, view, "Claim Another Name")
        assert fields(view)["packageName"]["defaultValue"] == "", view


def test_npm_claimer_explains_refusals(data):
    site = Site({})
    with drive(data, "npm-claimer", site, [TOKEN]) as port:
        session, view = port.open("claim-npm-package")
        assert "npm Token Is Needed" in markdown(view), view
        press(port, session, view, "Open Settings")
        assert port.calls[-1][0] == "host.settings.open"
        session, view = port.open("claim-npm-package", preferences={"npmToken": TOKEN})
        site.down = 503
        view = press(port, session, view, "Claim Package", packageName="free", otp="")
        assert "Nothing was published" in notice(view, "failure")
        site.down = None
        key = "PUT registry.npmjs.org/free"
        for answer, said in [
            ((401, {"error": "x"}, {"WWW-Authenticate": "OTP"}), "one-time password"),
            ((401, {"error": "nope"}), "Rejected the Token"),
            ((403, {"error": f"Too similar to {TOKEN} freeze"}), "Too similar to … freeze"),
            ((409, {}), "already exists"),
            ((429, ""), "limiting"),
            ((500, "oops"), "before trying again"),
        ]:
            site.table[key], before = answer, sum(a[0] == key for a in site.asked)
            view = press(port, session, view, "Claim Package", packageName="free", otp="")
            assert said in notice(view, "failure"), (said, view["effects"])
            assert sum(a[0] == key for a in site.asked) == before + 1, "Sent more than once"
        site.table[key] = {"ok": True}
        assert "free is yours" in markdown(press(port, session, view, "Claim Package", packageName="free", otp=""))


# --- repology-search ------------------------------------------------------------------------

def package(repo, **extra):
    return {"repo": repo, "srcname": "jq", "visiblename": "jq", "version": "1.8", "status": "newest", **extra}


def test_repology_search(data):
    many = [package("debian_12", version=f"1.{n}") for n in range(120)]
    special = package("arch", binname="jq-bin", visiblename=None, summary="Processor *for* JSON", subrepo="extra",
                      licenses=["MIT AND BSD"], categories=["text"], maintainers=["me@example.com"])
    site = Site({"GET repology.org/api/v1/project/jq": [*many, special],
                 "GET repology.org/api/v1/project/nope": [], "GET repology.org/api/v1/project/bad": {"a": 1}})
    with drive(data, "repology-search", site) as port:
        session, view = port.open("search")
        assert empty(view)["title"] == "Search for a Package" and not site.asked
        port.search(session, "j")
        assert not site.asked, "One letter is too short"
        view = port.search(session, " JQ ")
        assert list(sections(view)) == ["debian_12"] and len(titles(view)) == 100, sections(view)
        assert props(view)["pagination"]["hasMore"] is True
        view = more(port, session)
        assert len(titles(view)) == 121 and len(site.asked) == 1, "The next page needs no request"
        assert props(view)["pagination"]["hasMore"] is False
        view = choose(port, session, view, "arch")
        assert sections(view) == {"arch": ["jq-bin"]} and len(site.asked) == 1
        press(port, session, view, "Copy Package Name", "jq-bin")
        assert copied(port) == "jq-bin"
        press(port, session, view, "Open in Browser", "jq-bin")
        assert opened(port) == "https://repology.org/projects/?search=jq-bin&inrepo=arch"
        detail = press(port, session, view, "Show Details", "jq-bin")
        text = shown(detail)
        assert "Processor *for* JSON" in text and '"MIT"' in text and '"BSD"' in text and "me@example.com" in text, text
        assert titles(back(port, session, detail)) == ["jq-bin"]
        view = port.search(session, "nope")
        assert empty(view)["title"] == "No Project With This Name"
        press(port, session, view, "Search on Repology")
        assert opened(port) == "https://repology.org/projects/?search=nope"
        assert "unexpected" in empty(port.search(session, "bad"))["description"]
        site.down = 502
        view = port.search(session, "jq")
        assert "502" in empty(view)["description"], view
        site.down = None
        view = press(port, session, view, "Try Again")
        assert titles(view) == ["jq-bin"], "The chosen repository is still in effect"
    with drive(data, "repology-search", site) as port:
        session, _ = port.open("search")
        assert titles(port.search(session, "jq")) == ["jq-bin"], "The choice is remembered"


# --- apis-guru-search -----------------------------------------------------------------------

def guru():
    out = {f"example{n:03}.com": {"added": "2020-01-01T12:00:00Z", "preferred": "1", "versions": {"1": {
        "swaggerUrl": f"https://api.apis.guru/{n}.json",
        "info": {"title": f"API {n:03}", "version": "1.0", "x-apisguru-categories": ["media"]}}}} for n in range(130)}
    out["weather.example:погода"] = {"added": "2020-01-01T12:00:00Z", "preferred": "2", "versions": {"1": {}, "2": {
        "updated": "2021-02-03T12:00:00Z", "swaggerUrl": "https://api.apis.guru/w.json",
        "info": {"title": "Погода", "version": "2", "description": "Rain <b>& sun",
                 "contact": {"url": "https://weather.example", "email": "me@weather.example"},
                 "license": {"name": "MIT"}, "x-logo": {"url": "https://weather.example/l.png"},
                 "x-apisguru-categories": ["open_data", "location"]}}}}
    return out


def test_apis_guru_search(data):
    site = Site({"GET api.apis.guru/v2/list.json": guru()})
    site.down = 500
    with drive(data, "apis-guru-search", site) as port:
        session, view = port.open("search-apis")
        assert "500" in empty(view)["description"], view
        site.down = None
        view = press(port, session, view, "Try Again")
        assert len(titles(view)) == 100 and "131 APIs" in sections(view), list(sections(view))
        view = more(port, session)
        assert len(titles(view)) == 131 and props(view)["pagination"]["hasMore"] is False
        options = [o["props"]["title"] for o in props(view)["searchBarAccessory"]["children"]]
        assert options == ["All Categories", "location", "media", "open data"], options
        view = port.search(session, "погода")
        assert titles(view) == ["Погода"] and notes(items(view)[0]) == ["open data", "2"], view
        press(port, session, view, "Copy Swagger URL", "Погода")
        assert copied(port) == "https://api.apis.guru/w.json"
        press(port, session, view, "Open OpenAPI Spec", "Погода")
        assert opened(port) == "https://api.apis.guru/w.json"
        detail = press(port, session, view, "Show Details", "Погода")
        assert "Rain <b>& sun" in markdown(detail) and "Feb 3, 2021" in shown(detail), detail
        press(port, session, detail, "Visit Website")
        assert opened(port).startswith("https://weather.example")
        view = back(port, session, detail)
        assert empty(choose(port, session, view, "media"))["title"] == "No Matching APIs"
        assert len(titles(port.search(session, ""))) == 100
        assert len(site.asked) == 2, "Filters need no request"
    site.down = 503
    with drive(data, "apis-guru-search", site) as port:
        session, view = port.open("search-apis")
        assert len(titles(view)) == 100 and len(site.asked) == 2, "The saved copy is used"
        view = press(port, session, view, "Refresh")
        (title,) = sections(view)
        assert "Saved copy from" in title and "503" in title and len(titles(view)) == 100, title
        site.down = None
        assert list(sections(press(port, session, view, "Refresh"))) == ["131 APIs"]


# --- crt-name -------------------------------------------------------------------------------

def test_crt_name(data):
    found = [{"sub": f"h{n:03}.example.com", "first_seen": f"2020-01-01T00:{n // 60:02}:{n % 60:02}Z"} for n in range(120)]
    found += [{"sub": "*.example.com", "first_seen": None}, {"sub": "Example.com.", "first_seen": "2009-07-03T20:37:11Z"},
              {"sub": "example.com", "first_seen": "2015-01-01T00:00:00Z"}]
    site = Site({"GET crt.name/v1/search": found})
    with drive(data, "crt-name", site) as port:
        session, view = port.open("search-apex", arguments={"apex": "https://Example.com/x"})
        assert site.asked[0][1] == {"apex": "example.com", "format": "json", "dates": "1"}, site.asked
        assert "122 Subdomains" in sections(view) and len(titles(view)) == 100, list(sections(view))
        assert titles(view)[0] == "example.com" and notes(items(view)[0]) == ["Jul 3, 2009"], items(view)[0]
        view = more(port, session)
        assert titles(view)[-1] == "*.example.com" and notes(items(view)[-1]) == ["Unknown date"]
        wild = [a["title"] for a in view["actions"] if a["id"] in items(view)[-1]["actionIds"]]
        assert wild[0] == "Copy Subdomain" and "Open Subdomain" not in wild, wild
        press(port, session, view, "Open Subdomain", "h007.example.com")
        assert opened(port) == "https://h007.example.com/"
        view = choose(port, session, view, "alphabetical")
        assert titles(view)[:2] == ["*.example.com", "example.com"], titles(view)[:2]
        reply = press(port, session, view, "Copy All Subdomains", "example.com")
        assert len(copied(port).split("\n")) == 122 and "122" in notice(reply), reply
        view = port.search(session, "H11")
        assert list(sections(view)) == ["10 of 122 Subdomains"], sections(view)
        view = port.search(session, "нет")
        assert empty(view)["title"] == "No Matching Subdomains" and len(site.asked) == 1
        site.down = 429
        view = press(port, session, view, "Refresh")
        assert empty(view)["title"] == "Search Failed", view
        press(port, session, view, "Open crt.name")
        assert opened(port) == "https://crt.name/"
        site.down = None
        press(port, session, view, "Try Again")
        assert len(titles(port.search(session, ""))) == 100
        site.table["GET crt.name/v1/search"] = (400, "invalid apex: publicsuffix")
        _, view = port.open("search-apex", arguments={"apex": "co.uk"})
        assert "publicsuffix" in empty(view)["description"], view
        site.table["GET crt.name/v1/search"] = (200, "null")
        _, view = port.open("search-apex", arguments={"apex": "nothing.example"})
        assert empty(view)["title"] == "No Subdomains Found"
        site.table["GET crt.name/v1/search"] = (200, "{}")
        _, view = port.open("search-apex", arguments={"apex": "strange.example"})
        assert "cannot be read" in empty(view)["description"], view
        count = len(site.asked)
        _, view = port.open("search-apex", arguments={"apex": "два слова"})
        assert empty(view)["title"] == "Enter a Valid Domain" and len(site.asked) == count, view


# --- dns-lookup -----------------------------------------------------------------------------

@contextmanager
def dns(records):
    """Classic DNS: `records[type]` lists the data of the answers; a number is a response code."""
    server, asked = socket.socket(socket.AF_INET, socket.SOCK_DGRAM), []
    server.bind(("127.0.0.1", 0))

    def serve():
        while True:
            try:
                question, sender = server.recvfrom(512)
            except OSError:
                return
            kind = struct.unpack("!H", question[-4:-2])[0]
            asked.append(kind)
            answers = records.get(kind, [])
            code, answers = (answers, []) if isinstance(answers, int) else (0, answers)
            reply = question[:2] + struct.pack("!5H", 0x8180 | code, 1, len(answers), 0, 0) + question[12:]
            for body in answers:
                reply += struct.pack("!HHHIH", 0xC00C, kind, 1, 60, len(body)) + body
            server.sendto(reply, sender)

    Thread(target=serve, daemon=True).start()
    try:
        yield {"TEZBAR_PORT_FIXTURE_DNS": f"127.0.0.1:{server.getsockname()[1]}"}, asked
    finally:
        server.close()


RESOLVERS = ["dns.google/resolve", "cloudflare-dns.com/dns-query", "doh.dns.sb/dns-query", "dns.alidns.com/resolve"]
CODES = {"A": 1, "NS": 2, "SOA": 6, "MX": 15, "TXT": 16}


def over_https(query, _):
    kind = CODES[query["type"]]
    data = {1: ["10.0.0.1", "9.0.0.1"], 16: ['"v=spf1" " -\\"all\\""'], 15: ["10 mx.example.com."]}.get(kind, [])
    authority = [{"type": 6, "data": "ns. me. 7 1 2 3 300"}]
    return {"Status": 0, "Answer": [{"type": 5, "data": "alias."}, *({"type": kind, "data": d} for d in data)], "Authority": authority}


def test_dns_lookup_fast_check(data):
    site = Site({f"GET {resolver}": over_https for resolver in RESOLVERS})
    local = {1: [bytes([9, 0, 0, 1]), bytes([10, 0, 0, 1])], 15: 3, 16: [b"\x05other"]}
    with dns(local) as (env, asked), drive(data, "dns-lookup", site, env=env) as port:
        session, view = port.open("dns-lookup", arguments={"domain": "https://Example.com/x"})
        assert list(sections(view)) == ["Fast Check: A records of example.com (All identical)"], sections(view)
        assert titles(view) == ["Google", "Cloudflare", "DNS.SB", "Alibaba", "System DNS"]
        assert (row(view, "Google")["subtitle"], notes(row(view, "Google"))) == ("9.0.0.1", ["+1", "DoH"])
        assert notes(row(view, "System DNS")) == ["+1", "UDP"] and asked == [1], asked
        press(port, session, view, "Copy All Records", "Google")
        assert copied(port) == "9.0.0.1\n10.0.0.1"
        press(port, session, view, "Copy 10.0.0.1", "Google")
        assert copied(port) == "10.0.0.1"
        view = choose(port, session, view, "MX")
        assert "Answers differ" in list(sections(view))[0], sections(view)
        assert row(view, "Google")["subtitle"] == "10 mx.example.com"
        assert row(view, "System DNS")["subtitle"] == "Not found (NXDOMAIN)"
        view = choose(port, session, view, "SOA")
        assert row(view, "Google")["subtitle"] == "Serial: 7 | TTL: 300", items(view)
        view = choose(port, session, view, "TXT")
        assert row(view, "Google")["subtitle"] == 'v=spf1 -"all"', items(view)
        view = press(port, session, view, "Show Details", "Google")
        assert props(view)["isShowingDetail"] is True
        assert "DNS over HTTPS" in shown(view) and "### 1 TXT record" in shown(view), view
        count = len(site.asked)
        view = port.search(session, "other.example")
        assert titles(view) == ["Look Up other.example"] and len(site.asked) == count, "Typing asks nobody"
        view = press(port, session, view, "Run Fast Check", "Look Up other.example")
        assert "other.example" in list(sections(view))[0] and site.asked[-1][1]["name"] == "other.example"
        assert empty(port.search(session, "8.8.8.8"))["title"] == "DNS Lookup"
        assert empty(port.search(session, ""))["title"] == "DNS Lookup"
    with dns(local) as (env, _), drive(data, "dns-lookup", site, env=env) as port:
        _, view = port.open("dns-lookup", arguments={"domain": "example.com"})
        assert props(view)["isShowingDetail"] is True, "The choice is remembered"


def test_dns_lookup_transports_and_recovery(data):
    site = Site({f"GET {resolver}": over_https for resolver in RESOLVERS})
    site.down = 503
    with dns({1: [bytes([9, 0, 0, 1])]}) as (env, asked), drive(data, "dns-lookup", site, env=env) as port:
        def look(transport):
            return port.open("dns-lookup", arguments={"domain": "example.com"}, preferences={"fastCheckTransport": transport})

        session, view = look("doh")
        assert row(view, "Google")["subtitle"] == "Unavailable" and asked == [1], view
        assert "1/5 identical" in list(sections(view))[0], sections(view)
        site.down = None
        view = press(port, session, view, "Refresh", "Google")
        assert notes(row(view, "Google")) == ["+1", "DoH"], items(view)
        site.down = 503
        _, view = look("auto")
        assert all(notes(item) == ["UDP"] for item in items(view)), "HTTPS is blocked"
        count = len(site.asked)
        look("auto")
        look("udp")
        assert len(site.asked) == count, "Blocked addresses are not tried again"
    with drive(data, "dns-lookup", site) as port:
        _, view = port.open("dns-lookup", arguments={"domain": "example.com"}, preferences={"fastCheckTransport": "udp"})
        assert all(item["subtitle"] == "Unavailable" for item in items(view)), items(view)


def test_dns_lookup_global_check(data):
    base, looks = "api.globalping.io/v1/measurements", []

    def answer(country, city, result):
        return {"probe": {"country": country, "city": city, "network": "Net", "asn": 5}, "result": result}

    def measured(*_):
        looks.append(1)
        if len(looks) < 3:
            return {"status": "in-progress", "results": []}
        return {"status": "finished", "results": [
            answer("FR", "Paris", {"status": "finished", "statusCodeName": "NOERROR", "resolver": "private",
                                   "answers": [{"type": "A", "value": "9.0.0.1"}, {"type": "CNAME", "value": "x."}]}),
            answer("JP", "Tokyo", {"status": "finished", "statusCodeName": "NXDOMAIN", "answers": []}),
            answer("US", "Dallas", {"status": "offline"})]}

    site = Site({f"POST {base}": (202, {"id": "abc", "probesCount": 3}), f"GET {base}/abc": measured})
    key = "gp_s3cretKey"
    with drive(data, "dns-lookup", site, [key]) as port:
        session, view = port.open("dns-lookup")
        assert empty(view)["title"] == "DNS Lookup"
        view = port.search(session, "example.com")
        site.down = 429
        view = press(port, session, view, "Run Global Check", "Look Up example.com")
        assert empty(view)["title"] == "Globalping Limit Reached", view
        press(port, session, view, "Open Settings")
        assert port.calls[-1][0] == "host.settings.open"
        site.down = None
        view = press(port, session, view, "Try Again")
        order = json.loads([a for a in site.asked if a[0].startswith("POST")][-1][3])
        assert (order["type"], order["target"], len(order["locations"])) == ("dns", "example.com", 8), order
        assert titles(view) == ["🇫🇷 Paris", "🇯🇵 Tokyo", "🇺🇸 Dallas"] and len(looks) == 3, titles(view)
        assert [i["subtitle"] for i in items(view)] == ["9.0.0.1", "Not found (NXDOMAIN)", "Probe offline"]
        assert not any("authorization" in a[2] for a in site.asked)
        view = press(port, session, view, "Return to Fast Check", "🇫🇷 Paris")
        assert "Fast Check" in list(sections(view))[0]
        session, view = port.open("dns-lookup", arguments={"domain": "example.com"}, preferences={"globalpingToken": key})
        view = press(port, session, view, "Run Global Check", "Google")
        assert site.asked[-1][2]["authorization"] == f"Bearer {key}" and "🇫🇷 Paris" in titles(view)
        site.down = 401
        view = press(port, session, view, "Refresh", "🇫🇷 Paris")
        assert empty(view)["title"] == "Invalid API Key", view
        site.down, site.table[f"POST {base}"] = None, (422, {"error": {"message": "No suitable probes"}})
        assert "No suitable probes" in empty(press(port, session, view, "Try Again"))["description"]


# --- query-domains --------------------------------------------------------------------------

def test_query_domains_needs_a_key(data):
    key = "qd_s3cretKey"
    site = Site({})
    with drive(data, "query-domains", site, [key]) as port:
        session, view = port.open("check-domain-availability")
        assert empty(view)["title"] == "An API Key Is Needed" and not site.asked, view
        press(port, session, view, "Open Settings")
        assert port.calls[-1][0] == "host.settings.open"
        port.dispose(session)
        _, view = port.open("check-domain-availability", preferences={"apiKey": key, "tldList": "com, io"})
        assert "2 extensions" in empty(view)["description"] and not site.asked, view

def test_query_domains_results(data):
    api, key = "GET api.query.domains/api/v1", "qd_s3cretKey"

    def check(query, _):
        return {"error": 0, "data": {"domains": [
            {"domain": d, "status": "available" if d.endswith(".io") else "registered",
             "registered": "1999-05-01T00:00:00Z", "expires": None} for d in query["domain"].split(",")]}}

    site = Site({f"{api}/check": check,
                 f"{api}/whois": {"parsed": {"registered": "1999-05-01T00:00:00Z", "expires": "2001-01-01", "registrar": "Рег|истратор"}},
                 f"{api}/traffic/acme.com": {"error": 0, "data": {"traffic": {"2026-01-01": 1234567, "2025-12-01": 10}}}})
    with drive(data, "query-domains", site, [key]) as port:
        settings = {"apiKey": key, "tldList": "com, io"}
        session, view = port.open("check-domain-availability", preferences=settings)
        view = port.search(session, "Acme.xyz")
        assert site.asked[-1][1]["domain"] == "acme.xyz,acme.com,acme.io", site.asked[-1]
        assert site.asked[-1][2]["authorization"] == f"Bearer {key}"
        assert sections(view) == {"Your Query": ["acme.xyz"], "Available": ["acme.io"], "Registered": ["acme.com"]}
        assert row(view, "acme.com")["subtitle"] == "1999-05" and row(view, "acme.io")["subtitle"] == ""
        press(port, session, view, "Copy Domain", "acme.io")
        assert copied(port) == "acme.io"
        press(port, session, view, "Visit Website", "acme.com")
        assert opened(port) == "https://acme.com/"
        detail = press(port, session, view, "Show Details", "acme.com")
        text = markdown(detail)
        assert "1999-05-01" in text and "Expired" in text and "Рег|истратор" in text, text
        assert "| Jan 2026 | 1.23M |" in text and "| Dec 2025 | 10 |" in text, text
        view = back(port, session, detail)
        count = len(site.asked)
        detail = press(port, session, view, "Show Details", "acme.io")
        assert "ready to be registered" in markdown(detail) and len(site.asked) == count
        view = back(port, session, detail)
        site.table[f"{api}/traffic/acme.com"] = (404, "")
        detail = press(port, session, view, "Show Details", "acme.com")
        assert "1999-05-01" in markdown(detail) and "No traffic data" in markdown(detail), detail
        site.down = 500
        detail = press(port, session, detail, "Refresh")
        assert "500" in markdown(detail), detail
        site.down = None
        assert "1999-05-01" in markdown(press(port, session, detail, "Try Again"))
        session, view = port.open("check-domain-availability", preferences=settings)
        assert empty(port.search(session, "два слова"))["title"] == "Not a Domain Name"
        for status, said in [(401, "Invalid API Key"), (503, "Could Not Check Domains")]:
            site.down = status
            view = port.search(session, "acme")
            assert empty(view)["title"] == said, view
        site.down = None
        assert "acme.com" in titles(press(port, session, view, "Try Again"))
        site.table[f"{api}/check"] = {"error": 7, "message": f"Quota used up for {key}"}
        assert empty(port.search(session, "acme"))["description"] == "Quota used up for …"


# --- search-domain --------------------------------------------------------------------------

def rdap(taken):
    table = {}
    for name in ["free.com", "example.com", "example.co.uk"]:
        table[f"GET rdap.org/domain/{name}"] = (302, "", {"Location": f"https://rdap.registry.example/v1/domain/{name}"})
    for name in taken:
        table[f"GET rdap.registry.example/v1/domain/{name}"] = {
            "objectClassName": "domain", "ldhName": name.upper(), "handle": "H-1", "status": ["active"],
            "events": [{"eventAction": "registration", "eventDate": "1995-08-14T12:00:00Z"}],
            "nameservers": [{"ldhName": "NS1.EXAMPLE.COM"}],
            "entities": [{"roles": ["registrar"], "vcardArray": ["vcard", [["fn", {}, "text", "Registrar Inc"]]]}]}
    return Site(table)


def test_search_domain(data):
    site = rdap(["example.com", "example.co.uk"])
    with drive(data, "search-domain", site) as port:
        session, view = port.open("search-domain")
        view = press(port, session, view, "Search Domain", domain="два слова")
        assert "Enter a domain name" in fields(view)["domain"]["error"] and not site.asked
        view = press(port, session, view, "Search Domain", domain="free")
        assert notice(view) == "Available: free.com" and "free.com is available" in shown(view), view
        press(port, session, view, "Purchase")
        assert opened(port) == "https://www.namecheap.com/domains/registration/results/?domain=free.com"
        view = press(port, session, view, "Search Domain", domain="https://www.example.com/x")
        assert notice(view) == "Registered: example.com", view
        assert "Purchase" not in [a["title"] for a in view["actions"]]
        detail = press(port, session, view, "View Details")
        facts = {i["title"]: i["subtitle"] for i in items(detail)}
        assert (facts["Created"], facts["Expires"], facts["Registrar"]) == ("Aug 14, 1995", "Unknown", "Registrar Inc"), facts
        press(port, session, detail, "Copy Value", "Nameservers")
        assert copied(port) == "ns1.example.com"
        press(port, session, detail, "Open Domain", "Domain")
        assert opened(port) == "https://example.com/"
        view = press(port, session, detail, "Back to Search", "Domain")
        # The resolver knows no registry for this ending. That is not the same as a free domain.
        view = press(port, session, view, "Search Domain", domain="example.io")
        assert "does not offer" in notice(view, "failure") and "available" not in shown(view), view
        site.down = 503
        view = press(port, session, view, "Search Domain", domain="example.co.uk")
        assert "503" in notice(view, "failure") and "could not be checked" in shown(view), view
        site.down = None
        view = press(port, session, view, "Search Domain", domain="example.co.uk")
        assert notice(view) == "Registered: example.co.uk"
        history = press(port, session, view, "View History")
        assert titles(history) == ["example.co.uk", "example.com", "free.com"], "Failures are not kept"
        assert fields(back(port, session, history))["domain"]


def test_search_domain_with_a_broken_answer(data):
    # Verisign's 404 cannot be read to its end. Only a clean status may decide that a name is free.
    class Cut(bytes):
        def __len__(self):
            return 100  # The announced length; the connection closes long before.

    site = rdap([])
    registry = "rdap.registry.example/v1/domain/"
    site.table[f"GET {registry}free.com"] = (404, Cut(b"{"))
    site.table[f"GET {registry}example.com"] = (200, Cut(b"{"))
    site.table[f"HEAD {registry}example.com"] = (200, "")
    with drive(data, "search-domain", site) as port:
        session, view = port.open("search-domain")
        view = press(port, session, view, "Search Domain", domain="free.com")
        assert notice(view) == "Available: free.com", view
        assert [a[0] for a in site.asked][-2:] == [f"GET {registry}free.com", f"HEAD {registry}free.com"], site.asked
        view = press(port, session, view, "Search Domain", domain="example.com")
        assert "connection dropped" in notice(view, "failure") and "is available" not in shown(view), view


def test_search_domain_history(data):
    site = rdap(["example.com"])
    with drive(data, "search-domain", site) as port:
        session, view = port.open("history")
        assert empty(view)["title"] == "No History Yet"
        view = press(port, session, view, "Search Domain")
        for name in ["free.com", "example.com"]:
            view = press(port, session, view, "Search Domain", domain=name)
        assert "example.com: Registered" in shown(view), view
    with drive(data, "search-domain", site) as port:
        session, view = port.open("history")
        assert titles(view) == ["example.com", "free.com"]
        assert row(view, "free.com")["subtitle"] == "Available for purchase"
        press(port, session, view, "Purchase", "free.com")
        assert opened(port).endswith("?domain=free.com")
        press(port, session, view, "Open in Browser", "example.com")
        assert opened(port) == "https://example.com/"
        view = choose(port, session, view, "asc")
        assert titles(view) == ["free.com", "example.com"]
        port.say["response"] = 0
        assert press(port, session, view, "Delete", "free.com")["mode"] == "unchanged"
        assert "free.com" in port.calls[-1][1]["title"]
        assert press(port, session, view, "Clear All History", "free.com")["mode"] == "unchanged"
        _, again = port.open("history")
        assert titles(again) == ["free.com", "example.com"], "Refused, and the order is remembered"
        port.say["response"] = 1
        view = press(port, session, view, "Delete", "free.com")
        assert titles(view) == ["example.com"] and "deleted" in notice(view)
        view = press(port, session, view, "Clear All History", "example.com")
        assert empty(view)["title"] == "No History Yet" and notice(view) == "History Cleared"


# --- whost ----------------------------------------------------------------------------------

@contextmanager
def whost(data):
    hosts = data / "etc" / "hosts"
    hosts.parent.mkdir(exist_ok=True)
    if not hosts.exists():
        hosts.write_bytes("# моё\r\n1.2.3.4 mine\r\n".encode("cp1251"))
    with drive(data / "app", "whost", env={"TEZBAR_PORT_FIXTURE_HOSTS": str(hosts)},
               effects={"host.shell.openWithApp": True}) as port:
        yield port, hosts


@windows_only
def test_whost(data):
    own = "# моё\r\n1.2.3.4 mine\r\n".encode("cp1251")
    with whost(data) as (port, hosts):
        session, view = port.open("whost")
        assert empty(view)["title"] == "No Profiles Yet" and hosts.read_bytes() == own
        form = press(port, session, view, "New Profile")
        for values, field in [({"name": " ", "entries": "::1 a"}, "name"), ({"name": "Dev", "entries": "::1 a\nx y"}, "entries")]:
            form = press(port, session, form, "Save", **values)
            assert fields(form)[field]["error"] and fields(form)["entries"]["defaultValue"] == values["entries"], form
        assert hosts.read_bytes() == own, "A wrong form changes nothing"
        view = press(port, session, form, "Save", name="Dev", entries="127.0.0.1 api.local # local\n::1 b.local")
        assert notice(view) == "Profile Created: Dev." and notes(row(view, "Dev")) == ["Enabled", "2"], view
        text = hosts.read_bytes()
        assert text.startswith(own) and b"\r\n127.0.0.1\tapi.local # local\r\n::1\tb.local\r\n" in text, text
        assert (hosts.parent / "hosts.flushed").exists(), "The DNS cache is emptied"
        assert (data / "app" / "hosts.previous").read_bytes() == own, "There is a backup"
        view = press(port, session, view, "Disable Profile", "Dev")
        assert notice(view) == "Disabled: Dev." and b"\r\n# 127.0.0.1\tapi.local" in hosts.read_bytes()
        press(port, session, view, "Copy Hosts Snippet", "Dev")
        assert copied(port) == "127.0.0.1\tapi.local # local\n::1\tb.local"
        form = press(port, session, view, "Edit Profile", "Dev")
        assert fields(form)["name"]["defaultValue"] == "Dev", form
        view = press(port, session, form, "Save", name="Работа", entries="10.0.0.1 new.local")
        assert notice(view) == "Profile Updated: Работа." and notes(row(view, "Работа")) == ["Disabled", "1"]
        assert "# 10.0.0.1\tnew.local" in hosts.read_bytes().decode("utf-8", "replace")
        press(port, session, view, "Open Hosts File", "Работа")
        assert port.calls[-1] == ("host.shell.openWithApp", {"path": str(hosts), "appPath": "notepad.exe"})
        assert "DNS cache is empty" in notice(press(port, session, view, "Flush DNS", "Работа"))
    with whost(data) as (port, hosts):
        session, view = port.open("whost")
        assert titles(view) == ["Работа"]
        port.say["response"] = 0
        before = hosts.read_bytes()
        assert press(port, session, view, "Delete Profile", "Работа")["mode"] == "unchanged"
        assert "Работа" in port.calls[-1][1]["title"] and hosts.read_bytes() == before
        port.say["response"] = 1
        view = press(port, session, view, "Delete Profile", "Работа")
        assert empty(view)["title"] == "No Profiles Yet"
        assert hosts.read_bytes() == own + b"\r\n# === wHost managed start ===\r\n# === wHost managed end ===\r\n"


@windows_only
def test_whost_keeps_profiles_and_file_together(data):
    with whost(data) as (port, hosts):
        session, view = port.open("whost")
        view = press(port, session, press(port, session, view, "New Profile"), "Save", name="Dev", entries="::1 a.local")
        before = hosts.read_bytes()
        # The helper runs without administrator rights here, as if the user had said no.
        os.chmod(hosts, stat.S_IREAD)
        try:
            view = press(port, session, view, "Disable Profile", "Dev")
            assert "declined" in notice(view, "failure") and notes(row(view, "Dev")) == ["Enabled", "1"], view
            _, again = port.open("whost")
            assert notes(row(again, "Dev")) == ["Enabled", "1"], "The profile went back"
            assert hosts.read_bytes() == before and not (data / "app" / "hosts.next").exists()
        finally:
            os.chmod(hosts, stat.S_IWRITE)
        view = press(port, session, view, "Disable Profile", "Dev")
        assert notes(row(view, "Dev")) == ["Disabled", "1"], view
        broken = hosts.read_bytes().replace(b"# === wHost managed end ===", b"")
        hosts.write_bytes(broken)
        view = press(port, session, view, "Enable Profile", "Dev")
        assert "damaged" in notice(view, "failure") and hosts.read_bytes() == broken, view


# --- instant-domain-search ------------------------------------------------------------------

def tools(_, body):
    call = json.loads(body)["params"]
    label = call["arguments"]["name"]

    def found(name, tld, registered, **extra):
        return {"label": name, "tld": tld, "isRegistered": registered, "czdap": registered, "securityTrails": registered,
                "isRegisteredAsOf": "2026-01-02", "markets": [],
                "research_url": f"https://instantdomainsearch.com/research?q={name}.{tld}&src=mcp", **extra}

    if label == "strange":
        return {"jsonrpc": "2.0", "id": 1, "result": {"isError": True, "content": [{"type": "text", "text": "Error: no"}]}}
    if call["name"] == "search_domains":
        sale = {"market": "sedo.com", "price": 123400, "type": "buyNow"}
        rows = [found(label, tld, n % 2 == 0) for n, tld in enumerate(call["arguments"]["tlds"][:4])]
        rows += [found(label, "sale", True, markets=[sale]), found(label, "odd", False, czdap=None, securityTrails=None)]
        data = {"domains": rows}
        return {"jsonrpc": "2.0", "id": 1, "result": {"structuredContent": data, "content": []}}
    data = json.dumps({"variations": [found(f"get{label}", "com", False), found(f"get{label}", "com", False)]})
    event = json.dumps({"jsonrpc": "2.0", "id": 1, "result": {"content": [{"type": "text", "text": data}]}})
    return 200, f"event: message\ndata: {event}\n\n", {"Content-Type": "text/event-stream"}


def test_instant_domain_search(data):
    site = Site({"POST mcp.instantdomainsearch.com/mcp": tools})
    with drive(data, "instant-domain-search", site, effects={"host.clipboard.pasteText": True}) as port:
        session, view = port.open("search-domains")
        assert empty(view)["title"] == "Search for Domain Names"
        port.search(session, "a")
        assert not site.asked, "One letter is too short"
        view = port.search(session, "Acme.dev")
        sent = [json.loads(a[3])["params"] for a in site.asked]
        assert {s["name"] for s in sent} == {"search_domains", "generate_domain_variations"}, sent
        tlds = next(s for s in sent if s["name"] == "search_domains")["arguments"]["tlds"]
        assert tlds[:2] == ["dev", "com"] and len(tlds) == 20, tlds
        assert not any("raycast" in json.dumps(a[2]).lower() for a in site.asked), "The port says who it is"
        assert sections(view) == {
            "Extensions (as of 2026-01-02)": ["acme.dev", "acme.com", "acme.net", "acme.org", "acme.sale", "acme.odd"],
            "Generator": ["getacme.com"], "Premium": ["acme.sale"]}, sections(view)
        states = {title: notes(row(view, title)) for title in ["acme.dev", "acme.com", "acme.sale", "acme.odd"]}
        assert states == {"acme.dev": ["Taken"], "acme.com": ["Available"], "acme.sale": ["For Sale"], "acme.odd": ["Unknown"]}
        assert row(view, "acme.sale")["subtitle"] == "$1,234"
        press(port, session, view, "Buy", "acme.com")
        assert opened(port) == "https://instantdomainsearch.com/research?q=acme.com&src=mcp"
        press(port, session, view, "Look Up", "acme.dev")
        press(port, session, view, "View Details", "acme.com")
        assert opened(port) == "https://instantdomainsearch.com/check/acme.com"
        press(port, session, view, "Copy Domain", "acme.com")
        assert copied(port) == "acme.com"
        press(port, session, view, "Paste Domain", "getacme.com")
        assert port.calls[-1] == ("host.clipboard.pasteText", {"text": "getacme.com"})
        count = len(site.asked)
        view = choose(port, session, view, "premium")
        assert list(sections(view)) == ["Premium"] and len(site.asked) == count
        assert empty(port.search(session, "-bad-"))["title"] == "Not a Domain Name"
        assert empty(port.search(session, "strange"))["description"] == "Error: no"
        for status, title in [(429, "Too Many Requests"), (500, "Could Not Search Domains")]:
            site.down = status
            view = port.search(session, "acme")
            assert empty(view)["title"] == title, view
        site.down = None
        assert titles(press(port, session, view, "Try Again")) == ["acme.sale"]
    with drive(data, "instant-domain-search", site) as port:
        session, _ = port.open("search-domains")
        assert list(sections(port.search(session, "acme"))) == ["Premium"], "The category is remembered"


if __name__ == "__main__":
    run(globals())
