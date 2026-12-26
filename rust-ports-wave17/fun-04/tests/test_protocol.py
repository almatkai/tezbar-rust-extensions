"""Protocol tests for the fun-04 lane. Run through tools/verify.py.

Every request goes to a local server and every link, copy and question to this file, so nothing here
can reach an account, a Discord channel, a browser or the clipboard. All names are invented.
"""
from contextlib import contextmanager
from datetime import date, datetime, timedelta, timezone
import json
from pathlib import Path
import sys
import time
from urllib.parse import parse_qsl, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
TRAY = {"host.tray.set": True, "host.tray.remove": True, "host.background.retain": {"retained": True},
        "host.background.release": {"retained": False}}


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
def drive(data, slug, site=None, secrets=(), effects=None, copies=False):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret may
    be in a view, a host call or a readable file; with `copies` the clipboard may have one."""
    say = {"response": 1}
    host = {"host.shell.open": True, "host.clipboard.write": True, "host.settings.open": True,
            "host.dialog.confirm": lambda _: dict(say), **(effects or {})}
    with web(site or Site({})) as (origin, _), Port(BINS, LANE, slug, data, host, origin) as port:
        port.say, replies, inner, current = say, [], port.request, {}

        def request(method, **params):
            session, pressed = params.get("sessionId"), (params.get("payload") or {}).get("actionId")
            # The extension ignores buttons of a view that was replaced, so a test must not press them.
            assert not pressed or f'"{pressed}"' in current[session], "this view was already replaced"
            reply = inner(method, **params)
            replies.append(reply)
            if isinstance(reply, dict) and reply.get("root"):
                current[session] = json.dumps(reply)
            return reply
        port.request = request
        yield port
        calls = [call for call in port.calls if not copies or call[0] != "host.clipboard.write"]
        shown = json.dumps([replies, calls], ensure_ascii=False)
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


def press(port, session, view, title, row=None, kind="List.Item", **values):
    return port.act(session, action(view, title, row and item(view, row, kind)), **values)


def offers(view, row=None, kind="List.Item"):
    """The titles of the actions of a view, or of one row."""
    ids = item(view, row, kind)["actionIds"] if row else [a["id"] for a in view["actions"]]
    names = {a["id"]: a["title"] for a in view["actions"]}
    return [names[key] for key in ids]


def notice(reply):
    return " ".join(effect.get("title") or "" for effect in reply.get("effects") or [])


def extras(row):
    return [extra["text"] if "text" in extra else extra["tag"]["value"] for extra in row.get("accessories") or []]


def _part(view, row):
    if not row:
        return view["root"]
    return next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == row)


def facts(view, row=None):
    """Metadata labels of a Detail, or of the side panel of the row called `row`."""
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(_part(view, row)) if n["type"].endswith("Metadata.Label")}


def tags(view, row=None):
    """Tag lists of a Detail, or of the side panel of `row`: title and texts."""
    return {n["props"]["title"]: [c["props"]["text"] for c in n["children"]] for n in nodes(_part(view, row)) if n["type"].endswith("Metadata.TagList")}


def panel(view, row):
    """The text beside the list row called `row`."""
    return next(n["props"]["markdown"] for n in nodes(_part(view, row)) if n["type"] == "List.Item.Detail").replace("\\", "")


def says(view):
    """The text of an empty list or of a Detail."""
    root = view["root"]
    if root["type"] == "Detail":
        return root["props"]["markdown"].replace("\\", "")
    return " ".join(f"{e['title']} {e['description']}" for kind in ("Grid.EmptyView", "List.EmptyView") for e in items(view, kind))


def fields(view):
    assert view["root"]["type"] == "Form", view["root"]["type"]
    return {n["props"]["id"]: n["props"] for n in nodes(view["root"]) if n["props"].get("id")}


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def asked(port):
    return [params for method, params in port.calls if method == "host.dialog.confirm"]


def opened(port):
    return [params["target"] if "target" in params else params["url"] for method, params in port.calls if method == "host.shell.open"]


def copied(port):
    params = [params for method, params in port.calls if method == "host.clipboard.write"][-1]
    return params["text"] if "text" in params else json.dumps(params, ensure_ascii=False)


def fails_then_recovers(port, site, command, limits="limits", **options):
    """Opens a command while the service is broken in several ways, then again when it works."""
    session = view = None
    for down, words in [((503, "<h1>down</h1>"), "HTTP 503"), ((200, "no json"), "not valid JSON"), ((429, {}, {"Retry-After": "60"}), limits)]:
        site.down = down
        if session is None:
            session, view = port.open(command, **options)
        else:
            view = press(port, session, view, "Refresh")
        assert words in says(view) and not titles(view) and not titles(view, "Grid.Item"), (words, says(view))
        assert "<h1>" not in json.dumps(view)
    site.down = None
    return session, press(port, session, view, "Refresh")


def trays(port):
    return [params for method, params in port.calls if method == "host.tray.set"]


def entries(port):
    return [i["title"] for i in trays(port)[-1]["items"]]


def click(port, title, **options):
    menu = trays(port)[-1]
    entry = next(i for i in menu["items"] if i["title"] == title)
    return port.request("background.event", resourceId=menu["resourceId"], actionId=entry["id"], **options)


def pump(port, drawn):
    """Serves host calls of background work until the menu is as `drawn(entries)` wants it."""
    while not trays(port) or not drawn(entries(port)):
        frame = port._frame(20)
        if frame["type"] == "request":
            port._serve(frame)
        else:
            assert frame["type"] != "response", frame


def options(view):
    return [n["props"]["value"] for n in nodes(view["root"]) if n["type"] == "List.Dropdown.Item"]


def choose(port, session, view, value):
    """Uses the menu beside the search field."""
    menu = next(n["props"] for n in nodes(view["root"]) if n["type"] == "List.Dropdown")
    assert value in options(view), (value, options(view))
    return port.act(session, menu["actionId"], value=value)


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def has_more(view):
    return view["root"]["props"]["pagination"]["hasMore"]


# --- Donut and Nano Snake -----------------------------------------------------------------------

def test_donut_turns_until_it_is_closed(data):
    with drive(data, "donut") as port:
        session, first = port.open("show-donut")
        picture = says(first)
        assert picture.startswith("```\n") and "=" in picture and len(picture.splitlines()) == 24
        time.sleep(0.25)
        second = port.refresh(session)
        assert says(second) != picture
        assert notice(press(port, session, second, "Start Over")) == ""
        assert port.search(session, "x")["mode"] == "unchanged"
        port.dispose(session)
        assert not port.calls
        # The alarm asked for pictures, and it is off after closing.
        assert port.events, "no picture was asked for"
        before = port.frames.qsize()
        time.sleep(0.3)
        assert port.frames.qsize() == before


def snake(view):
    """Head and food on the board: (column, line)."""
    lines = [line[1:-1] for line in panel(view, titles(view)[0]).splitlines() if line.startswith("│")]
    assert len(lines) == 4 and all(len(line) == 40 for line in lines), lines
    found = {}
    for y, line in enumerate(lines):
        for x in range(20):
            found[line[2 * x:2 * x + 2]] = (x, y)
    return found["▓▓"], found["()"]


def test_nano_snake_is_played_by_typing(data):
    with drive(data, "nano-games") as port:
        session, view = port.open("play-nano-snake")
        assert titles(view)[1] == "Score: 0" and view["title"] == "Score: 0"
        typed, way = "", "d"
        for _ in range(60):
            (x, y), (fx, fy) = snake(view)
            want = "d" if fx > x else "a" if fx < x else "w" if fy < y else "s"
            if want != way:
                typed, way = typed + want, want
            time.sleep(0.13)
            view = port.search(session, typed)
            if titles(view)[1] != "Score: 0":
                break
        assert titles(view)[1] == "Score: 1" and "Playing" in panel(view, "Score: 1")
        for _ in range(60):  # straight on until the wall
            time.sleep(0.13)
            view = port.refresh(session)
            if "Game over" in panel(view, titles(view)[1]):
                break
        score = int(titles(view)[1].split()[1])
        assert score >= 1 and notice(view) == f"New high score: {score}" and f"Best: {score}" in view["title"]
        assert port.refresh(session)["mode"] == "unchanged", "nothing moves after the end"
        press(port, session, view, "Copy Score")
        assert f"score {score}" in copied(port)
        view = press(port, session, view, "Restart Game")
        assert titles(view)[1] == "Score: 0" and "Playing" in panel(view, "Score: 0")
        # A pasted text does not steer, and other letters do nothing.
        assert snake(port.search(session, "wasdwasd и ещё"))[0][1] == 2
        port.dispose(session)
    with drive(data, "nano-games") as port:
        _, view = port.open("play-nano-snake")
        assert f"Best: {score}" in view["title"], "the best score is kept"


# --- Cocktail DB ----------------------------------------------------------------------------------

BAR = "GET www.thecocktaildb.com/api/json/v1/testkey77/"
KEY = {"api_key": " testkey77 "}


def drink(number, name, **more):
    return {"idDrink": str(number), "strDrink": name, "strDrinkThumb": f"https://img.example/{number}.jpg", **more}


FIZZ = drink(7, "Лимонный Fizz 😀", strTags="Sour,Cold", strAlcoholic="Non alcoholic", strCategory="Test", strGlass="Tall glass",
             strInstructions="Shake it | *well*", strIngredient1="Lemon", strMeasure1="2 oz", strIngredient2="Water", strVideo="https://video.example/7")


def bar():
    def search(query, *_):
        return {"drinks": [FIZZ, drink(8, "Plain")] if query["s"] == "fizz" else None}

    def by_part(query, *_):
        return {"drinks": [drink(7, FIZZ["strDrink"])] if query["i"] == "lemon" else None}
    return Site({BAR + "search.php": search, BAR + "filter.php": by_part, BAR + "lookup.php": lambda query, *_: {"drinks": [FIZZ] if query["i"] == "7" else None}})


def test_cocktails_need_a_key(data):
    site = bar()
    with drive(data, "cocktail-db", site) as port:
        for command, given in [("search-cocktail-by-name", {}), ("search-cocktail-by-ingredient", {"ingredient": "lemon"})]:
            session, view = port.open(command, arguments=given)
            assert "Set Your API Key" in says(view) and "test key 1" in says(view)
            press(port, session, view, "Open Settings")
            press(port, session, view, "Read About Keys")
        assert not site.calls and opened(port) == ["https://www.thecocktaildb.com/api.php"] * 2
        _, view = port.open("search-cocktail-by-name", preferences={"api_key": "../../x"})
        assert "Check Your API Key" in says(view) and not site.calls
        _, view = port.open("search-cocktail-by-name", preferences={"api_key": "wrong"})
        assert "Key Not Accepted" in says(view)


def test_cocktails_by_name(data):
    site = bar()
    with drive(data, "cocktail-db", site, ["testkey77"]) as port:
        session, view = port.open("search-cocktail-by-name", arguments={"name": "fizz"}, preferences=KEY)
        assert titles(view) == [FIZZ["strDrink"], "Plain"] and titles(view, "List.Section") == ["2 drinks"]
        assert extras(item(view, FIZZ["strDrink"])) == ["Sour", "Cold", "Non alcoholic"]
        press(port, session, view, "View on TheCocktailDB", FIZZ["strDrink"])
        press(port, session, view, "Copy Link", "Plain")
        assert opened(port)[0].startswith("https://www.thecocktaildb.com/drink/7-") and copied(port) == "https://www.thecocktaildb.com/drink/8-Plain-Cocktail"
        view = press(port, session, view, "Show Details", "Plain")
        assert view["root"]["props"]["isShowingDetail"] and "| Lemon | 2 oz |" in panel(view, FIZZ["strDrink"])
        assert facts(view, FIZZ["strDrink"])["Glass"] == "Tall glass" and tags(view, FIZZ["strDrink"])["Tags"] == ["Sour", "Cold"]
        assert "No Matching Drinks" in says(port.search(session, "нет"))
        assert site.calls[-1][1] == {"s": "нет"}
        _, view = port.open("search-cocktail-by-name", arguments={"name": "fizz"}, preferences=KEY)
        assert view["root"]["props"]["isShowingDetail"], "the choice is kept"
        site.table[BAR + "search.php"] = {"drinks": {"strDrink": "Bad key"}}
        assert "TheCocktailDB Refused the Search Bad key" in says(port.search(session, "x"))


def test_cocktails_by_ingredient(data):
    site = bar()
    with drive(data, "cocktail-db", site, ["testkey77"]) as port:
        session, view = fails_then_recovers(port, site, "search-cocktail-by-ingredient", arguments={"ingredient": "lemon"}, preferences=KEY)
        assert titles(view, "Grid.Item") == [FIZZ["strDrink"]] and view["root"]["type"] == "Grid"
        page = press(port, session, view, "View Drink", FIZZ["strDrink"], "Grid.Item")
        assert "Shake it | *well*" in says(page) and facts(page)["ID"] == "7" and page["title"] == FIZZ["strDrink"]
        view = back(port, session, page)
        assert titles(view, "Grid.Item") == [FIZZ["strDrink"]] and len(site.sent("lookup")) == 1
        site.table[BAR + "lookup.php"] = {"drinks": None}
        assert "Drink Not Found" in says(press(port, session, view, "View Drink", FIZZ["strDrink"], "Grid.Item"))


# --- Disney ---------------------------------------------------------------------------------------

TOONS = "GET api.disneyapi.dev/character"


def toon(number, name, films=(), shows=(), **more):
    return {"_id": number, "name": name, "films": list(films), "tvShows": list(shows), "imageUrl": f"https://img.example/{number}.png",
            "sourceUrl": f"https://wiki.example/{number}", **more}


def toons():
    pip, mila = toon(1, "Пип 😀", ["The Long (Test) Film"], ["Show One"], allies=["Mila"]), toon(2, "Mila", sourceUrl="", imageUrl=None)

    def answer(query, *_):
        if "name" in query:
            found = [one for one in (pip, mila) if query["name"].lower() in one["name"].lower()]
            return {"info": {"totalPages": 1}, "data": found[0] if len(found) == 1 else found}
        if "films" in query:
            return {"info": {"totalPages": 1}, "data": [pip]}
        return {"info": {"totalPages": 2}, "data": [pip, mila] if query["page"] == "1" else [mila, toon(3, "Zed")]}
    return Site({TOONS: answer})


def test_disney_characters(data):
    site = toons()
    with drive(data, "disney", site) as port:
        session, view = fails_then_recovers(port, site, "index")
        assert titles(view) == ["Пип 😀", "Mila"] and has_more(view)
        assert tags(view, "Пип 😀") == {"Films": ["The Long (Test) Film"], "TV Shows": ["Show One"], "Allies": ["Mila"]}
        assert "https://img.example/1.png" in panel(view, "Пип 😀") and "Browse Films" not in offers(view, "Mila")
        view = more(port, session)
        assert titles(view) == ["Пип 😀", "Mila", "Zed"] and not has_more(view), "nobody is listed twice"
        press(port, session, view, "Open Character Wiki", "Пип 😀")
        press(port, session, view, "Search Character Wiki", "Mila")
        press(port, session, view, "Copy Character Name", "Zed")
        assert opened(port) == ["https://wiki.example/1", "https://disney.fandom.com/wiki/Special:Search?query=Mila"] and copied(port) == "Zed"
        assert titles(port.search(session, "mila")) == ["Mila"]
        view = port.search(session, "nobody")
        assert "No Characters Found" in says(view)
        session, view = port.open("index", preferences={"showImages": False})
        assert "img.example" not in json.dumps(view)


def test_disney_films_and_favourites(data):
    site = toons()
    with drive(data, "disney", site) as port:
        session, view = port.open("index")
        view = press(port, session, view, "Add to Favourites", "Mila")
        assert "Added to Favourites" in notice(view) and extras(item(view, "Mila")) == ["★"]
        films = press(port, session, view, "Browse Films", "Пип 😀")
        assert films["title"] == "Films with Пип 😀" and titles(films) == ["The Long (Test) Film"]
        inside = press(port, session, films, "Show Characters")
        assert titles(inside) == ["Пип 😀"] and site.calls[-1][1]["films"] == r"The Long \(Test\) Film"
        view = back(port, session, back(port, session, inside))
        view = choose(port, session, view, "films")
        before = len(site.calls)
        assert "Type a Title" in says(view)
        assert titles(port.search(session, "long")) == ["Пип 😀"] and len(site.calls) == before + 1
    site.down = (503, "")
    with drive(data, "disney", site) as port:
        session, view = port.open("index")
        assert "HTTP 503" in says(view)
        view = choose(port, session, view, "favourites")
        assert titles(view) == ["Mila"], "favourites are there without the service"
        assert "No Matching Favourites" in says(port.search(session, "пип"))
        view = port.search(session, "")
        view = press(port, session, view, "Remove from Favourites", "Mila")
        assert "No Favourites Yet" in says(view) and "Removed from Favourites" in notice(view)


# --- Bug bounty programs --------------------------------------------------------------------------

def test_bug_bounty_programs(data):
    programs = [{"name": "Мост 😀", "url": "https://bridge.example/security", "domains": ["*.bridge.example", "b.example"], "bounty": True, "swag": True},
                {"name": "Trap", "url": "javascript:alert(1)", "domains": ["file:///srv/x"]},
                {"name": "User", "url": "https://user:pass@evil.example/"}, 5,
                *({"name": f"Company {n}", "url": f"https://c{n}.example/", "domains": [f"c{n}.example"]} for n in range(150))]
    site = Site({"GET raw.githubusercontent.com/projectdiscovery/public-bugbounty-programs/main/dist/data.json": {"programs": programs}})
    with drive(data, "public-bug-bounty-and-vulnerability-disclosure-programs", site) as port:
        session, view = fails_then_recovers(port, site, "index")
        assert len(titles(view)) == 100 and has_more(view)
        row = item(view, "Мост 😀")
        assert extras(row) == ["swag", "bounty"] and row["subtitle"] == "2 domains" and "domain=bridge.example" in row["icon"]["source"]
        for bad in ("Trap", "User"):
            assert offers(view, bad) == ["Refresh"], "only http and https are opened"
        press(port, session, view, "Open Program", "Мост 😀")
        press(port, session, view, "Copy Link", "Company 3")
        assert opened(port) == ["https://bridge.example/security"] and copied(port) == "https://c3.example/"
        view = more(port, session)
        assert len(titles(view)) == 153 and not has_more(view)
        loads = len(site.calls)
        assert titles(port.search(session, "мост")) == ["Мост 😀"]
        assert "No Matching Programs" in says(port.search(session, "x" * 5000)) and len(site.calls) == loads
        site.table = {name: {"programs": {}} for name in site.table}
        assert "No Programs" in says(port.open("index")[1])


# --- Fathom ---------------------------------------------------------------------------------------

FATHOM = {"apiToken": "fathom-secret-1", "siteId": "SITE A"}
FATHOM_ROWS = {
    "pathname": [{"pathname": "/статья", "pageviews": "1500"}, {"pathname": "/b", "pageviews": "500"}],
    "referrer_hostname": [{"referrer_hostname": "https://www.search.example", "pageviews": "3"}, {"referrer_hostname": None, "pageviews": 1}],
    "device_type": [{"device_type": "Phone", "pageviews": "1"}],
    "browser": [{"browser": "Browser X", "pageviews": "1"}],
    "country_code": [{"country_code": "KZ", "pageviews": "1"}],
}


def fathom():
    def allowed(answer):
        def check(query, body, headers):
            if headers.get("authorization") != "Bearer fathom-secret-1":
                return 401, {"error": "Unauthenticated."}
            return answer(query)
        return check
    live = {"total": 12, "content": [{"pathname": "/статья", "total": "7"}], "referrers": [{"referrer_hostname": "https://a.example", "total": 2}]}
    return Site({"GET api.usefathom.com/v1/aggregations": allowed(lambda query: FATHOM_ROWS[query["field_grouping"]]),
                 "GET api.usefathom.com/v1/current_visitors": allowed(lambda query: live if query.get("detailed") else {"total": 1})})


def test_fathom_lists(data):
    site = fathom()
    with drive(data, "fathom-analytics-stats", site, ["fathom-secret-1"]) as port:
        session, view = fails_then_recovers(port, site, "browse-pageviews", "ten questions", preferences=FATHOM)
        assert [(i["title"], extras(i)) for i in items(view)] == [("/статья", ["1,500 (75.0%)"]), ("/b", ["500 (25.0%)"])]
        query = site.calls[-1][1]
        assert query["entity_id"] == "SITE A" and query["date_from"] == str(date.today()) and "date_to" not in query
        loads = len(site.calls)
        assert titles(port.search(session, "стат")) == ["/статья"] and "Nothing Found" in says(port.search(session, "zzz")) and len(site.calls) == loads
        choose(port, session, port.search(session, ""), "last-month")
        first = date.today().replace(day=1) - timedelta(days=1)
        assert site.calls[-1][1]["date_from"] == str(first.replace(day=1)) and site.calls[-1][1]["date_to"] == f"{first} 23:59:59"
        port.open("browse-pageviews", preferences=FATHOM)
        assert "date_to" in site.calls[-1][1], "the period is kept"
        for command, rows in [("browse-referrers", ["search.example", "Direct"]), ("browse-devices", ["Phone"]), ("browse-browsers", ["Browser X"]), ("browse-countries", ["Kazakhstan"])]:
            assert titles(port.open(command, preferences=FATHOM)[1]) == rows
            assert "date_to" not in site.calls[-1][1]
        site.table["GET api.usefathom.com/v1/aggregations"] = []
        assert "No Visits in This Period" in says(port.open("browse-devices", preferences=FATHOM)[1])


def test_fathom_setup_and_redirects(data):
    site = fathom()
    with drive(data, "fathom-analytics-stats", site, ["fathom-secret-1", "bad-secret-2"]) as port:
        session, view = port.open("browse-pageviews")
        assert "Set Up Fathom" in says(view) and not site.calls
        press(port, session, view, "Open Settings")
        _, view = port.open("browse-pageviews", preferences={**FATHOM, "apiToken": "bad-secret-2"})
        assert "Check Your Token and Site ID" in says(view)
        site.table["GET api.usefathom.com/v1/aggregations"] = (302, "", {"Location": "https://elsewhere.example/login"})
        _, view = port.open("browse-pageviews", preferences=FATHOM)
        assert "Check Your Token" in says(view)
        assert not [call for call in site.sent("elsewhere.example") if "authorization" in call[3]], "the token stays with Fathom"
        for command in ("open-dashboard", "open-site-settings", "current-visitors", "current-visitors-menu-bar"):
            port.open(command, error="Enter the ID of your site")
        port.open("current-visitors-menu-bar", preferences={"siteId": "SITE A"}, error="Enter your API token")
        port.open("open-dashboard", preferences=FATHOM)
        port.open("open-site-settings", preferences=FATHOM)
        assert opened(port) == ["https://app.usefathom.com/?site=SITE%20A", "https://app.usefathom.com/sites/SITE%20A"]
        assert port.open("current-visitors", preferences=FATHOM)[1]["message"] == "1 visitor on your site now"
        site.down = (503, "")
        port.open("current-visitors", preferences=FATHOM, error="HTTP 503")


def test_fathom_menu_bar(data):
    site = fathom()
    with drive(data, "fathom-analytics-stats", site, ["fathom-secret-1"], TRAY) as port:
        port.open("current-visitors-menu-bar", preferences=FATHOM)
        assert trays(port)[-1]["title"] == "12" and entries(port)[:2] == ["Visitors: 12", "7 /статья"]
        site.down = (503, "")
        click(port, "Refresh Now")
        assert "HTTP 503" in trays(port)[-1]["tooltip"] and trays(port)[-1]["title"] == ""
    with drive(data, "fathom-analytics-stats", site, ["fathom-secret-1"], TRAY) as port:
        port.request("background.activate", key="current-visitors-menu-bar", data={})
        pump(port, lambda shown: "HTTP 503" in shown[0])
        site.down = None
        click(port, "Refresh Now")
        assert trays(port)[-1]["title"] == "12", "token and site are kept"
        click(port, "Open in Fathom")
        assert opened(port) == ["https://app.usefathom.com/?range=today&site=SITE%20A"]
        click(port, "Remove This Item")
        assert port.calls[-1] == ("host.tray.remove", {"resourceId": "current-visitors-menu-bar"})
    assert not list(data.glob("*.protected")), "the token is forgotten with the item"


# --- Arc Helper -----------------------------------------------------------------------------------

ARC = "GET metaforge.app/api/arc-raiders/"


def thing(slug, name, **more):
    return {"id": slug, "name": name, "item_type": "Material", "rarity": "Rare", "value": 1200, "icon": f"https://cdn.example/{slug}.webp", **more}


GEAR = thing("gear-1", "Ржавая Gear")
PLAN = thing("plan-1", "Bow Plan", item_type="Blueprint", rarity="Epic", guide_url="/arc-raiders/guides/bow")
PLAN2 = thing("plan-2", "Axe Plan", item_type="Blueprint")


def raiders():
    now = int(time.time() * 1000)
    minute = 60_000

    def stuff(query, *_):
        if "ids" in query:
            whole = {**(PLAN if query["ids"] == "plan-1" else GEAR), "description": "A useful *thing*.", "workbench": "Bench 2", "stat_block": {"fireRate": 5},
                     "components": [{"quantity": 3, "component": PLAN}], "sold_by": [{"trader_name": "Ann", "price": 900}], "locations": [{"map": "dam"}],
                     "article": "<p>Read <a href=\"/arc-raiders/x\">this</a></p>"}
            return {"data": [whole]}
        if query.get("item_type") == "Blueprint":
            return {"data": [PLAN, PLAN2], "pagination": {"hasNextPage": False}}
        if query.get("search"):
            return {"data": [], "pagination": {"hasNextPage": False}}
        first = query["page"] == "1"
        return {"data": [GEAR, PLAN] if first else [PLAN, thing("wire", "Wire")], "pagination": {"hasNextPage": first}}

    arcs = [{"id": "bee", "name": "Bee", "description": "It stings.", "icon": "", "image": "https://cdn.example/bee.webp", "loot": [{"item": GEAR}], "data": {"variants": [{"can_fly": True}]}},
            {"id": "crab", "name": "Crab", "description": "Slow", "loot": []}]
    quests = [{"id": "q1", "name": "First Steps", "trader_name": "Ann", "objectives": ["Open a door"], "xp": 100, "rewards": [{"item": GEAR, "quantity": 2}]},
              {"id": "q2", "name": "Second Дело", "trader_name": "Bo", "objectives": ["Find wire", "Dance"], "required_items": [{"item": PLAN, "quantity": 1}],
               "manifest": {"prerequisites": [{"quest_id": "q1", "name": "Old name"}], "objective_graph": [{"description": "Dance", "optional": True}]}, "locations": [{"map": "spaceport"}]}]
    events = [{"name": "Night Raid", "map": "Dam", "startTime": now - minute, "endTime": now + 30 * minute}, {"name": "Storm", "map": "Spaceport", "startTime": now + 20 * minute, "endTime": now + 80 * minute},
              {"name": "Ceasefire", "map": "Dam", "startTime": now + 200 * minute, "endTime": now + 260 * minute}, {"name": "Past", "map": "Dam", "startTime": 1, "endTime": 2}]

    def stamp(minutes):
        return (datetime.now(timezone.utc) + timedelta(minutes=minutes)).isoformat()
    traders = {"data": {"Zed": [{**GEAR, "trader_price": 777, "description": "Old"}], "Ann": [{**PLAN, "trader_price": 50}]},
               "ermal": {"offers": [{"id": "o1", "offer_title": "Gear Swap", "coin_cost": 0, "offer_start": stamp(-5), "offer_end": stamp(60), "item": GEAR,
                                     "accepted_items": [{**PLAN, "amount": 2}, {"id": "any", "name": "Any Tool", "is_category": True}]}],
                         "permanent_services": [{"id": "s1", "name": "Repair", "description": "Makes it new", "coin_cost": 300, "accepted_items": []}]}}
    return Site({ARC + "items": stuff, ARC + "arcs": {"data": arcs}, ARC + "quests": {"data": quests}, ARC + "events-schedule": {"data": events, "region": "north_europe"}, ARC + "traders": traders})


def test_arc_items(data):
    site = raiders()
    with drive(data, "arc-helper", site) as port:
        session, view = fails_then_recovers(port, site, "search-items")
        assert titles(view) == ["Ржавая Gear", "Bow Plan"] and extras(item(view, "Bow Plan")) == ["Needed", "Epic", "🪙 1,200"]
        view = more(port, session)
        assert titles(view) == ["Ржавая Gear", "Bow Plan", "Wire"] and not has_more(view)
        press(port, session, view, "Open Guide", "Bow Plan")
        press(port, session, view, "Open in Browser", "Wire")
        press(port, session, view, "Copy Item Name", "Ржавая Gear")
        assert opened(port) == ["https://metaforge.app/arc-raiders/guides/bow", "https://metaforge.app/arc-raiders/database/item/wire"] and copied(port) == "Ржавая Gear"
        page = press(port, session, view, "View Details", "Ржавая Gear")
        text = says(page)
        assert "A useful *thing*." in text and "| Bow Plan | 3 | Epic |" in text and "- **Ann**: 900 coins" in text and "[this](<https://metaforge.app/arc-raiders/x>)" in text
        assert facts(page)["Workbench"] == "Bench 2" and facts(page)["Value"] == "1,200" and "- Dam Battlegrounds" in text
        related = press(port, session, page, "View Related Items")
        assert titles(related) == ["Bow Plan"]
        assert "Bow Plan" in press(port, session, related, "View Details")["title"]
        session, view = port.open("search-items")
        assert "No Items Found" in says(port.search(session, "нет"))
        view = choose(port, session, port.search(session, ""), "type:Blueprint")
        assert titles(view) == ["Bow Plan", "Axe Plan"]
        choose(port, session, view, "rarity:Epic")
        assert site.calls[-1][1] == {"page": "1", "rarity": "Epic"}


def test_arc_enemies_and_quests(data):
    site = raiders()
    with drive(data, "arc-helper", site) as port:
        session, view = fails_then_recovers(port, site, "search-arcs")
        assert titles(view) == ["Bee", "Crab"] and extras(item(view, "Bee")) == ["Flying", "📦 1"]
        loads = len(site.calls)
        assert titles(port.search(session, "ржавая")) == ["Bee"] and "No ARCs Found" in says(port.search(session, "zz")) and len(site.calls) == loads
        view = port.search(session, "")
        page = press(port, session, view, "View Details", "Bee")
        assert "It stings." in says(page) and "| Ржавая Gear | Rare |" in says(page) and facts(page)["Movement"] == "Flying"
        assert titles(press(port, session, page, "View Loot Items")) == ["Ржавая Gear"]

        session, view = port.open("search-quests")
        assert titles(view, "List.Section") == ["Ann (1)", "Bo (1)"] and extras(item(view, "First Steps")) == ["🎁 1", "100 XP"]
        page = press(port, session, view, "View Details", "Second Дело")
        text = says(page)
        assert "- Find wire" in text and "- Dance _(optional)_" in text and "## Requires\n\n- First Steps" in text and tags(page)["Maps"] == ["The Spaceport"]
        related = press(port, session, page, "View Related Quests")
        assert titles(related) == ["First Steps"] and titles(related, "List.Section") == ["Must Be Done First"]
        view = back(port, session, back(port, session, related))
        assert titles(choose(port, session, view, "Bo")) == ["Second Дело"]


def test_arc_events_and_traders(data):
    site = raiders()
    with drive(data, "arc-helper", site) as port:
        session, view = fails_then_recovers(port, site, "event-timers")
        assert titles(view, "List.Section") == ["Active Now", "Starting Soon", "Later"] and titles(view) == ["Night Raid", "Storm", "Ceasefire"]
        assert extras(item(view, "Night Raid")) == ["Active"] and extras(item(view, "Storm"))[1] == "20m"
        loads = len(site.calls)
        assert titles(port.refresh(session)) == titles(view) and len(site.calls) == loads, "the countdown needs no request"
        view = port.refresh(session)
        page = press(port, session, view, "View Details", "Ceasefire")
        assert "cannot hurt each other" in says(page) and facts(page)["Schedule Region"] == "North Europe"
        press(port, session, page, "Open Map")
        assert opened(port) == ["https://metaforge.app/arc-raiders/map/dam"]
        view = back(port, session, page)
        assert titles(choose(port, session, view, "map:Spaceport")) == ["Storm"]

        session, view = port.open("traders")
        assert titles(view) == ["Bow Plan", "Gear Swap", "Repair", "Ржавая Gear"] and titles(view, "List.Section") == ["Ann (1)", "Ermal: Barter Offers (1)", "Ermal: Services", "Zed (1)"]
        assert extras(item(view, "Gear Swap")) == ["Ends in 1h"] and extras(item(view, "Repair")) == ["🪙 300"]
        page = press(port, session, view, "View Offer", "Gear Swap")
        assert "| Bow Plan | 2 | Epic |" in says(page) and "| Any Tool | 1 | — |" in says(page) and facts(page)["Coin Cost"] == "No coin cost"
        found = press(port, session, page, "View Items")
        assert titles(found) == ["Ржавая Gear", "Bow Plan"], "a group of items has no page"
        view = back(port, session, back(port, session, found))
        assert "Makes it new" in says(press(port, session, view, "View Service", "Repair"))
        session, view = port.open("traders")
        view = choose(port, session, view, "Zed")
        assert facts(press(port, session, view, "View Details", "Ржавая Gear"))["Trader Price"] == "777"


def test_arc_maps_and_blueprints(data):
    site = raiders()
    with drive(data, "arc-helper", site) as port:
        session, view = port.open("open-map")
        assert len(titles(view)) == 7 and not site.calls
        press(port, session, view, "Open Interactive Map", "Blue Gate")
        press(port, session, view, "Copy Map URL", "Buried City")
        assert opened(port) == ["https://metaforge.app/arc-raiders/map/blue-gate"] and copied(port).endswith("/map/buried-city")

        session, view = port.open("blueprints")
        assert view["title"] == "Blueprints (0/2)"
        view = press(port, session, view, "Mark as Obtained", "Bow Plan")
        assert view["title"] == "Blueprints (1/2)" and "Marked as Obtained" in notice(view) and extras(item(view, "Bow Plan"))[0] == "✓ Obtained"
        view = press(port, session, view, "Add Duplicate", "Axe Plan")
        assert view["title"] == "Blueprints (2/2)" and item(view, "Axe Plan")["subtitle"] == "+1 duplicate", "a second one means there is a first"
        view = press(port, session, view, "Remove Duplicate", "Axe Plan")
        view = press(port, session, view, "Mark as Needed", "Axe Plan")
        assert titles(choose(port, session, view, "needed")) == ["Axe Plan"]
    with drive(data, "arc-helper", site) as port:
        session, view = port.open("blueprints")
        view = choose(port, session, view, "obtained")
        assert titles(view) == ["Bow Plan"], "the collection is kept"
        page = press(port, session, view, "View Details", "Bow Plan")
        assert tags(page)["Status"] == ["Obtained"] and "Mark as Needed" in offers(page)


# --- Fantasy Premier League -----------------------------------------------------------------------

FPL = "GET fantasy.premierleague.com/api/"
OWN = {"userTeamId": "77"}


def footballer(number):
    place = 1 if number in (1, 12) else 2 if number in (2, 3, 4, 5, 13) else 3 if number in (6, 7, 8, 9, 14) else 4
    name = "Ёлкин" if number == 10 else f"Player{number:02}"
    return {"id": number, "code": 1000 + number, "first_name": "Test", "second_name": name, "web_name": name, "team": 1 if number % 2 else 2, "element_type": place,
            "now_cost": 50 + number, "cost_change_event": 1 if number == 3 else 0, "cost_change_start": -2, "total_points": 100 - number, "points_per_game": "4.0", "form": f"{number}.0",
            "selected_by_percent": "12.5", "ep_next": "3.1", "transfers_in_event": 5000, "transfers_out_event": 100, "minutes": 900, "goals_scored": 3, "assists": 1,
            "status": "d" if number == 2 else "a", "chance_of_playing_next_round": 75 if number == 2 else None, "news": "Knock" if number == 2 else "",
            "price_change_percent": number - 10, "price_change_projections": [{"likelihood": 5}] if number == 20 else []}


def football():
    weeks = [{"id": n, "name": f"Gameweek {n}", "deadline_time": f"20{26 if n < 3 else 90}-01-0{n}T10:00:00Z", "average_entry_score": 40 + n, "highest_score": 99,
              "finished": n == 1, "is_current": n == 2, "is_next": n == 3} for n in range(1, 5)]
    base = {"elements": [footballer(n) for n in range(1, 21)], "events": weeks,
            "teams": [{"id": 1, "code": 3, "name": "Northtown", "short_name": "NOR"}, {"id": 2, "code": 4, "name": "Southport", "short_name": "SOU"}],
            "element_types": [{"id": n, "singular_name_short": short, "plural_name": name} for n, short, name in [(1, "GKP", "Goalkeepers"), (2, "DEF", "Defenders"), (3, "MID", "Midfielders"), (4, "FWD", "Forwards")]]}
    leagues = [{"id": 9, "name": "Друзья", "league_type": "x", "entry_rank": 2, "entry_last_rank": 5, "rank_count": 60, "entry_percentile_rank": 5}, {"id": 10, "name": "World", "league_type": "s", "entry_rank": 1000, "entry_last_rank": 900}]
    entry = {"id": 77, "name": "Мост United", "player_first_name": "Test", "player_last_name": "Manager", "started_event": 1, "current_event": 2, "leagues": {"classic": leagues}}
    picks = {"active_chip": "bboost", "automatic_subs": [], "entry_history": {"points": 30, "total_points": 1100, "rank": 1234567, "overall_rank": 50000, "value": 1005, "bank": 5, "event_transfers": 2, "event_transfers_cost": 4, "points_on_bench": 8},
             "picks": [{"element": n, "position": n, "multiplier": 2 if n == 10 else 1 if n < 12 else 0, "is_captain": n == 10, "is_vice_captain": n == 6} for n in range(1, 16)]}
    live = {"elements": [{"id": n, "stats": {"total_points": 8 if n == 10 else 2, "minutes": 60, "goals_scored": 2 if n == 10 else 0}, "explain": [{"fixture": 5}]} for n in range(1, 16)]}

    def games(query, *_):
        week = int(query["event"])
        return [{"id": 3 + week, "event": week, "team_h": 1, "team_a": 2, "started": week < 3, "finished": week == 1, "minutes": 60, "team_h_score": 2 if week < 3 else None, "team_a_score": 1 if week < 3 else None,
                 "kickoff_time": f"2026-03-0{week}T15:00:00Z", "team_h_difficulty": 2, "team_a_difficulty": 4,
                 "stats": [{"identifier": "bps", "h": [{"element": 1, "value": 20}], "a": [{"element": 10, "value": 30}]}] if week == 2 else []}] if week < 4 else []

    def standings(query, *_):
        page = int(query["page_standings"])
        row = {1: {"entry": 77, "entry_name": "Мост United", "player_name": "Test Manager", "rank": 1, "last_rank": 2, "event_total": 42, "total": 1100},
               2: {"entry": 88, "entry_name": "Second", "player_name": "Other Manager", "rank": 2, "last_rank": 1, "event_total": 10, "total": 900}}[page]
        return {"standings": {"has_next": page == 1, "results": [row]}}
    season = {"history": [{"round": 1, "fixture": 4, "opponent_team": 1, "was_home": False, "total_points": 9, "minutes": 90, "goals_scored": 1, "value": 60, "team_h_score": 0, "team_a_score": 1, "expected_goals": "0.50", "expected_assists": "0.10"}],
              "fixtures": [{"event": 3, "is_home": True, "team_h": 2, "team_a": 1, "difficulty": 3, "kickoff_time": "2026-03-03T15:00:00Z"}],
              "history_past": [{"season_name": "2024/25", "start_cost": 55, "end_cost": 60, "minutes": 2000, "goals_scored": 11, "assists": 4, "total_points": 150}]}
    history = {"current": [{"event": 1, "points": 60, "overall_rank": 90000, "value": 1000, "event_transfers": 0}, {"event": 2, "points": 30, "overall_rank": 50000, "value": 1005, "event_transfers": 2, "event_transfers_cost": 4, "points_on_bench": 8}],
               "chips": [{"name": "bboost", "event": 2}], "past": [{"season_name": "2024/25", "total_points": 2000, "rank": 123456}]}
    table = {"bootstrap-static/": base, "entry/77/": entry, "entry/77/history/": history, "entry/77/transfers/": [{"event": 2, "element_in": 10, "element_out": 20}], "fixtures/": games,
             "element-summary/10/": season, "leagues-classic/9/standings/": standings, "event/1/live/": {"elements": []}, "event/2/live/": live, "entry/77/event/1/picks/": picks, "entry/77/event/2/picks/": picks}
    return Site({FPL + path: answer for path, answer in table.items()})


def test_fpl_asks_for_the_team_once(data):
    site = football()
    with drive(data, "fantasy-premier-league-rankings", site) as port:
        port.open("open-team", error="enter your FPL Team ID")
        session, view = port.open("my-team")
        assert list(fields(view)) == ["teamId"] and not site.calls
        press(port, session, view, "Open FPL Website")
        view = press(port, session, view, "Save Team ID", teamId="мой", error="Check the Form")
        assert "number after /entry/" in fields(view)["teamId"]["error"] and fields(view)["teamId"]["defaultValue"] == "мой"
        view = press(port, session, view, "Save Team ID", teamId="404", error="Check the Form")
        assert "no FPL team with ID 404" in fields(view)["teamId"]["error"]
        site.down = (503, "")
        view = press(port, session, view, "Save Team ID", teamId="77", error="Service Trouble")
        site.down = None
        view = press(port, session, view, "Save Team ID", teamId="https://fantasy.premierleague.com/entry/77/event/2")
        assert view["title"] == "Мост United · Gameweek 2"
    with drive(data, "fantasy-premier-league-rankings", site) as port:
        port.open("open-team")
        assert opened(port) == ["https://fantasy.premierleague.com/entry/77/event/2"], "the number is kept"
        site.down = (503, "")
        port.open("open-team")
        assert opened(port)[-1].endswith("/entry/77/history")
        session, view = port.open("my-team")
        site.down = None
        view = press(port, session, view, "Refresh")
        press(port, session, view, "Change Team ID", "Overall")
        assert port.calls[-1][0] == "host.settings.open"


def test_fpl_my_team(data):
    site = football()
    with drive(data, "fantasy-premier-league-rankings", site) as port:
        session, view = fails_then_recovers(port, site, "my-team", preferences=OWN)
        # Ten players with 2, the captain twice 8 + 3 and the goalkeeper 2 more, less 4 for transfers.
        points = item(view, "Gameweek points")
        assert points["subtitle"] == "40" and extras(points) == ["-4 hit", "Bench Boost", "Avg 42", "GW rank 1,234,567"], points
        assert titles(view, "List.Section") == ["Мост United · Test Manager", "Starting XI", "Bench"] and item(view, "Team value")["subtitle"] == "£100.5m"
        assert extras(item(view, "Ёлкин")) == ["C", "+3 bonus", "NOR (A)", "£6.0m", "22 pts"]
        assert extras(item(view, "Player02")) == ["⚠ Doubtful (75%)", "NOR (A)", "£5.2m", "2 pts"]
        pitch = press(port, session, view, "Show as Pitch", "Ёлкин")
        assert "data:image/svg+xml;base64," in says(pitch) and facts(pitch)["Points"] == "40" and facts(pitch)["Transfers"] == "2 (-4)"
        older = press(port, session, pitch, "Previous Gameweek (1)")
        assert older["title"].endswith("Gameweek 1") and facts(older)["Points"] == "30" and "Previous Gameweek (0)" not in offers(older)
        view = back(port, session, older)
        view = choose(port, session, view, "1")
        assert view["title"].endswith("Gameweek 1") and options(view) == ["2", "1"]
        site.table[FPL + "entry/77/event/2/picks/"] = None
        view = choose(port, session, view, "2")
        assert "No Squad" in says(view) and options(view) == ["2", "1"], "the menu stays as a way out"
        assert view["root"]["type"] == "List"
        view = choose(port, session, view, "1")
        page = press(port, session, view, "Show Player Details", "Ёлкин")
        text = says(page)
        assert "GW3 vs **NOR**, difficulty 3" in text and "| 1 | NOR (A) | **9** |" in text and facts(page)["Price change (season)"] == "-£0.2m"
        weeks = press(port, session, page, "Show All Gameweeks")
        assert titles(weeks) == ["GW1 at NOR", "2024/25"] and extras(item(weeks, "2024/25")) == ["2,000'", "11G 4A", "150 pts"]
        press(port, session, weeks, "Copy Player Name", "GW1 at NOR")
        assert copied(port) == "Test Ёлкин"
        _, view = port.open("my-team", preferences={"userTeamId": "404"})
        assert "No FPL Team with ID 404" in says(view) and "Open Settings" in offers(view)


def test_fpl_players_and_prices(data):
    site = football()
    with drive(data, "fantasy-premier-league-rankings", site) as port:
        session, view = fails_then_recovers(port, site, "players")
        assert len(titles(view)) == 20 and titles(view)[0] == "Player01"
        loads = len(site.calls)
        assert titles(port.search(session, "ёлк")) == ["Ёлкин"] and "No Players Found" in says(port.search(session, "zz")) and len(site.calls) == loads
        view = press(port, session, port.search(session, ""), "Sort by Price", "Player01")
        assert titles(view)[0] == "Player20"
        view = choose(port, session, view, "1")
        assert titles(view) == ["Player12", "Player01"]
        view = choose(port, session, view, "mine")
        assert "Set Your FPL Team ID" in says(view)
        form = press(port, session, view, "Set Team ID")
        view = press(port, session, form, "Cancel")
        view = press(port, session, view, "Set Team ID")
        view = press(port, session, view, "Save Team ID", teamId="77")
        assert len(titles(view)) == 15 and extras(items(view)[0])[0] == "★"

        session, view = port.open("price-changes")
        assert titles(view)[0] == "Player20" and extras(item(view, "Player20")) == ["+4,900", "10%", "Tonight: Very likely"] and "Ёлкин" not in titles(view)
        view = press(port, session, view, "Show Fallers First", "Player20")
        assert titles(view)[0] == "Player01"
        assert titles(choose(port, session, view, "changed")) == ["Player03"]
        site.table[FPL + "entry/77/"] = (503, "")
        _, view = port.open("price-changes")
        assert len(titles(view)) == 19, "the list works without the squad"


def test_fpl_fixtures(data):
    site = football()
    with drive(data, "fantasy-premier-league-rankings", site) as port:
        session, view = fails_then_recovers(port, site, "fixtures", preferences=OWN)
        assert titles(view) == ["NOR 2 - 1 SOU"] and extras(items(view)[0])[1:] == ["NOR 2", "SOU 4", "60'"] and "Ёлкин" in extras(items(view)[0])[0]
        page = press(port, session, view, "Show Fixture Details")
        assert page["title"] == "Northtown 2 - 1 Southport" and titles(page, "List.Section") == ["Northtown (H), difficulty 2", "Southport (A), difficulty 4"]
        assert extras(item(page, "Ёлкин")) == ["★", "£6.0m", "12.5%", "60'", "⚽ 2", "8 pts"] and "Player20" not in titles(page)
        view = press(port, session, back(port, session, page), "Next Gameweek (3)")
        assert titles(view) == ["Deadline", "NOR v SOU"] and view["title"].endswith("Gameweek 3")
        press(port, session, view, "Open Fixtures on FPL", "Deadline")
        assert opened(port) == ["https://fantasy.premierleague.com/fixtures/3"]
        assert titles(press(port, session, view, "Show Fixture Details", "NOR v SOU"))[0] == "Player01", "before the match both squads are listed"
        session, view = port.open("fixtures", preferences=OWN)
        assert "No Fixtures" not in says(view) and titles(choose(port, session, view, "4")) == ["Deadline"]


def test_fpl_history_and_leagues(data):
    site = football()
    with drive(data, "fantasy-premier-league-rankings", site) as port:
        session, view = fails_then_recovers(port, site, "history", preferences=OWN)
        assert titles(view) == ["Gameweek 2", "Gameweek 1", "Bench Boost", "2024/25"]
        assert item(view, "Gameweek 2")["subtitle"] == "30 pts (avg 42)" and extras(item(view, "Gameweek 2")) == ["Bench Boost", "-4", "2 FT", "Bench 8", "£100.5m", "50,000 ↑ 40,000"]
        assert titles(press(port, session, view, "Show Transfers", "Gameweek 2")) == ["Player20 → Ёлкин"]
        session, view = port.open("history", preferences=OWN)
        assert press(port, session, view, "Show Picks", "Gameweek 1")["title"].endswith("Gameweek 1")

        session, view = port.open("rankings", preferences=OWN)
        assert titles(view, "List.Section") == ["Invitational Leagues", "General Leagues"] and extras(item(view, "Друзья")) == ["↑ 3", "#2", "Top 5%"]
        view = press(port, session, view, "Show Standings", "Друзья")
        assert titles(view) == ["1. Мост United"] and has_more(view)
        view = more(port, session)
        assert titles(view) == ["1. Мост United", "2. Second"] and not has_more(view) and extras(item(view, "2. Second")) == ["↓ 1", "GW 10", "900 pts"]
        press(port, session, view, "Open League on FPL", "2. Second")
        assert opened(port) == ["https://fantasy.premierleague.com/leagues/9/standings/c"]
        assert press(port, session, view, "Show Team", "1. Мост United")["title"] == "Мост United · Gameweek 2"


def test_fpl_menu_bar(data):
    site = football()
    with drive(data, "fantasy-premier-league-rankings", site, effects=TRAY) as port:
        port.open("menu-bar")
        assert trays(port)[-1]["title"] == "FPL" and not site.calls
        port.open("menu-bar", preferences=OWN)
        assert trays(port)[-1]["title"] == "40" and "40 points · avg 42 · 4 pt hit" in entries(port) and "Ёлкин (C): 22 pts" in entries(port)
        assert {i.get("commandName") for i in trays(port)[-1]["items"]} == {None, "my-team", "history", "price-changes"}
        site.down = (503, "")
        click(port, "Refresh Now")
        assert "HTTP 503" in trays(port)[-1]["tooltip"]
        site.down = None
        click(port, "Refresh Now")
        assert trays(port)[-1]["title"] == "40"
        click(port, "Open on FPL")
        assert opened(port) == ["https://fantasy.premierleague.com/entry/77/event/2"]
        click(port, "Remove This Item")
        assert ("host.background.release", {"key": "menu-bar"}) in port.calls


# --- FocusFlow ------------------------------------------------------------------------------------

TOKEN = "test-token_0123456789abcdef"
HOOK = f"https://discord.com/api/webhooks/123456789/{TOKEN}"
CODE = f"987654321:{HOOK}"


def member(name, value):
    return {"name": name, "value": value, "inline": False}


class Channel(Site):
    """A Discord channel with the message of one team."""

    def __init__(self, *members):
        path = f"discord.com/api/webhooks/123456789/{TOKEN}"
        self.message = {"id": "987654321", "embeds": [{"title": "📚 Мост Study Leaderboard", "fields": list(members)}]}
        super().__init__({f"POST {path}": self.write, f"PATCH {path}/messages/987654321": self.write, f"GET {path}/messages/987654321": lambda *_: self.message})

    def write(self, query, body, headers):
        assert body["allowed_mentions"] == {"parse": []}
        self.message = {"id": "987654321", "embeds": body["embeds"]}
        return self.message

    def board(self):
        return {field["name"]: field["value"] for field in self.message["embeds"][0]["fields"]}


def session_ago(data, minutes):
    """Moves the start of the running session, as if the time had passed."""
    path = data / "focus" / "storage.json"
    store = json.loads(path.read_text(encoding="utf-8"))
    store["running"] -= minutes * 60_000
    path.write_text(json.dumps(store), encoding="utf-8")


def test_focus_create_a_team_and_study(data):
    site = Channel()
    with drive(data, "focus-flow", site, [TOKEN], copies=True) as port:
        port.open("start-session", error="No Team Yet")
        assert "No Team Yet" in says(port.open("leaderboard")[1]) and "No Team" in titles(port.open("my-stats")[1])
        session, view = port.open("create-team")
        view = press(port, session, view, "Create Team", webhookUrl="https://evil.example/api/webhooks/1/x", teamName="Мост", username="Аня 😀", error="Check the Form")
        assert "error" in fields(view)["webhookUrl"] and fields(view)["webhookUrl"]["defaultValue"] == "" and fields(view)["username"]["defaultValue"] == "Аня 😀"
        assert not site.calls
        view = press(port, session, view, "Create Team", webhookUrl=HOOK, teamName="Мост", username="Аня 😀")
        assert "Team Created" in notice(view) and copied(port) == CODE and "Мост" in says(view)
        assert site.sent("POST")[0][1] == {"wait": "true"} and site.board() == {"🥇 Аня 😀": "0m"}
        assert "Team Code Copied" in notice(press(port, session, view, "Copy Team Code"))

        port.open("stop-session", error="No Session")
        assert "Focus session started" in port.open("start-session")[1]["message"]
        assert "0m 📚 Started <t:" in site.board()["🥇 Аня 😀"]
        port.open("start-session", error="Already Studying")
        session_ago(data, 65)
        site.down = (500, "")
        port.open("stop-session", error="HTTP 500")
        site.down = None
        assert "Added 1h 5m" in port.open("stop-session")[1]["message"], "no time is lost when Discord fails"
        assert site.board() == {"🥇 Аня 😀": "65m"}
        view = port.open("leaderboard")[1]
        assert view["title"] == "Мост Leaderboard" and extras(item(view, "Аня 😀")) == ["1h 5m", "🥇"]
        session, view = port.open("my-stats")
        assert {i["title"]: i["subtitle"] for i in items(view)}["Total Study Time"] == "1h 5m" and item(view, "Team Rank")["subtitle"] == "1st of 1"
        assert not asked(port)


def test_focus_a_session_survives_a_restart(data):
    site = Channel(member("🥇 Боб", "30m"))
    with drive(data, "focus-flow", site, [TOKEN]) as port:
        session, view = port.open("join-team")
        view = press(port, session, view, "Join Team", teamCode="nonsense", username="", error="Check the Form")
        assert set(k for k, v in fields(view).items() if "error" in v) == {"teamCode", "username"}
        view = press(port, session, view, "Join Team", teamCode=CODE, username="Боб", error="Check the Form")
        assert "already has this name" in fields(view)["username"]["error"] and not site.sent("PATCH")
        view = press(port, session, view, "Join Team", teamCode=CODE, username="Аня")
        assert "Team Joined" in notice(view) and site.board() == {"🥇 Боб": "30m", "🥈 Аня": "0m"}
        session, view = port.open("my-stats")
        view = press(port, session, view, "Start Session")
        assert "Session Started" in notice(view) and titles(view)[0] == "Studying"
    session_ago(data, 45)
    with drive(data, "focus-flow", site, [TOKEN]) as port:
        session, view = port.open("my-stats")
        assert item(view, "Studying")["subtitle"] == "Started 45m ago"
        loads = len(site.calls)
        assert titles(port.refresh(session))[0] == "Studying" and len(site.calls) == loads, "the clock needs no request"
        view = press(port, session, port.refresh(session), "Stop Session")
        assert titles(view)[0] == "Not Studying" and site.board() == {"🥇 Аня": "45m", "🥈 Боб": "30m"}

        session, view = port.open("modify-session")
        view = press(port, session, view, "Shorten Session", minutes="99", error="Check the Form")
        assert "took only 45 minutes" in fields(view)["minutes"]["error"]
        view = press(port, session, view, "Shorten Session", minutes="20")
        assert "Session Shortened" in notice(view) and site.board() == {"🥇 Боб": "30m", "🥈 Аня": "25m"}
        assert "no finished session" in json.dumps(view), "a session is corrected once"
        # Somebody who only joined cannot reset the times.
        assert "Only the Creator" in says(port.open("team-settings")[1])
        site.down = (404, {})
        assert "Team Not Found" in says(port.open("leaderboard")[1])
        site.down = None


def test_focus_leaderboard_recovers(data):
    site = Channel()
    with drive(data, "focus-flow", site, [TOKEN], copies=True) as port:
        session, view = port.open("create-team")
        press(port, session, view, "Create Team", webhookUrl=HOOK, teamName="", username="Аня")
        assert titles(fails_then_recovers(port, site, "leaderboard")[1]) == ["Аня"]
        assert titles(fails_then_recovers(port, site, "team-settings")[1])[0] == "Study Team"


def test_focus_deletes_only_after_a_question(data):
    site = Channel()
    with drive(data, "focus-flow", site, [TOKEN], copies=True) as port:
        session, view = port.open("create-team")
        press(port, session, view, "Create Team", webhookUrl=HOOK, teamName="Мост", username="Аня")
        port.open("start-session")
        session_ago(data, 10)
        port.open("stop-session")
        port.say["response"] = 0
        session, view = port.open("modify-session")
        press(port, session, view, "Delete Session")
        assert len(asked(port)) == 1 and site.board() == {"🥇 Аня": "10m"}
        port.say["response"] = 1
        view = press(port, session, view, "Shorten Session", delete=True)
        assert "Session Deleted" in notice(view) and site.board() == {"🥇 Аня": "0m"} and len(asked(port)) == 2

        site.write({}, {"allowed_mentions": {"parse": []}, "embeds": [{"title": "📚 Мост Study Leaderboard", "fields": [member("🥇 Боб", "30m"), member("🥈 Аня", "5m 📚 Started <t:1700000000:R>")]}]}, {})
        session, view = port.open("team-settings")
        assert titles(view)[:2] == ["Мост", "2 members"] and titles(view)[3:] == ["Reset All Study Times", "Leave Team"]
        port.say["response"] = 0
        press(port, session, view, "Reset All Times", "Reset All Study Times")
        press(port, session, view, "Leave Team", "Leave Team")
        assert site.board()["🥇 Боб"] == "30m"
        port.say["response"] = 1
        view = press(port, session, view, "Reset All Times", "Reset All Study Times")
        assert "Times Reset" in notice(view) and set(site.board().values()) == {"0m"}

        # A second team replaces the first one only when the user agrees.
        port.say["response"] = 0
        other, form = port.open("create-team")
        writes = len(site.sent("POST"))
        press(port, other, form, "Create Team", webhookUrl=HOOK, teamName="New", username="Аня")
        assert "Start With a New Team" in asked(port)[-1]["title"] and len(site.sent("POST")) == writes
        port.say["response"] = 1
        view = press(port, session, view, "Leave Team", "Leave Team")
        assert "You Left the Team" in notice(view) and "No Team Yet" in says(view)
    assert not list(data.glob("*.protected"))


def test_focus_menu_bar(data):
    site = Channel()
    with drive(data, "focus-flow", site, [TOKEN], TRAY, copies=True) as port:
        port.open("menu-bar")
        assert entries(port)[0] == "Start Focus Session" and "Team Settings" not in entries(port)
        click(port, "Start Focus Session")
        pump(port, lambda shown: "Create a team" in shown[0])
        session, view = port.open("create-team")
        press(port, session, view, "Create Team", webhookUrl=HOOK, teamName="Мост", username="Аня")
        pump(port, lambda shown: "Team Settings" in shown and shown[0] == "Start Focus Session")
        click(port, "Start Focus Session")
        pump(port, lambda shown: shown[0] == "Focusing: 0m")
        assert trays(port)[-1]["title"] == "0m" and "Started" in site.board()["🥇 Аня"]
        session_ago(data, 25)
        click(port, "Refresh Now")
        assert trays(port)[-1]["title"] == "25m"
        click(port, "Stop Focus Session")
        pump(port, lambda shown: "Total Focus: 25m" in shown)
        assert site.board() == {"🥇 Аня": "25m"}
        click(port, "Remove This Item")
        assert ("host.tray.remove", {"resourceId": "menu-bar"}) in port.calls


if __name__ == "__main__":
    run(globals())
