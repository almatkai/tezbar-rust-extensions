"""Protocol tests for the applications-05 lane. Run through tools/verify.py.

Every database is a stand-in on this computer (see servers.py), every web request goes to a local
server, and every link, copy, menu and question comes to this file. Nothing here can reach a real
database, an account, a browser or the clipboard. Tests whose name starts with `test_encrypted_`
save an address and need the encryption of the system to work.
"""
import base64
from contextlib import contextmanager, redirect_stdout
from io import StringIO
import json
from pathlib import Path
import socket
import sys
import time
from urllib.parse import parse_qsl, quote, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(LANE.parent / "tools"), str(LANE / "tests")]
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402
from servers import Database  # noqa: E402

BINS = sys.argv[1]
SLASH = chr(92)


# --- helpers ----------------------------------------------------------------------------------

class Site:
    """Canned answers by "METHOD host/path". An answer is JSON data, a finished (status, body), or
    a function of (query, body) that returns one of these."""

    def __init__(self, table):
        self.table, self.down, self.calls = table, None, []

    def __call__(self, method, host, path, query, headers, body):
        key = f"{method} {host}{unquote(path)}"
        try:
            sent = json.loads(body) if body else None
        except ValueError:
            sent = body.decode(errors="replace")
        self.calls.append((key, sent, {name.lower(): value for name, value in headers.items()}))
        if self.down:
            return self.down
        answer = self.table.get(key)
        if callable(answer):
            answer = answer(dict(parse_qsl(query)), sent)
        if answer is None:
            return 404, {"message": f"no {key}"}
        return answer if isinstance(answer, tuple) else (200, answer)

    def sent(self, part):
        """The bodies of the requests whose address contains `part`."""
        return [body for key, body, _ in self.calls if part in key]


@contextmanager
def drive(data, slug, site, secrets=(), effects=None):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret may
    be in a view, a host call or a readable file."""
    say = {"response": 1}
    host = {"host.shell.open": True, "host.clipboard.write": True, "host.settings.open": True,
            "host.dialog.confirm": lambda _: dict(say), **(effects or {})}
    store = data / "ext"
    with web(site) as (origin, _), Port(BINS, LANE, slug, store, host, origin) as port:
        port.say, replies, inner = say, [], port.request

        def request(method, **params):
            reply = inner(method, **params)
            replies.append(reply)
            return reply
        port.request = request
        try:
            yield port
        except AssertionError as error:
            last = replies[-1] if replies and isinstance(replies[-1], dict) else {}
            error.args = (f"{error} | last answer: {notice(last)} | {says(last) if 'root' in last else ''} {titles(last) if 'root' in last else ''}",)
            raise
        shown = json.dumps([replies, port.calls, port.events], ensure_ascii=False)
        for secret in secrets:
            assert secret not in shown, f"{secret} was shown"
    for file in store.rglob("*"):
        if file.is_file():
            raw = file.read_bytes()
            for secret in secrets:
                assert secret.encode() not in raw, f"{secret} is readable in {file.name}"


def item(view, title):
    found = [i for i in items(view) if i["title"] == title]
    assert found, f"No row {title!r} in {titles(view)}"
    return found[0]


def press(port, session, view, title, row=None, /, **values):
    return port.act(session, action(view, title, row and item(view, row)), **values)


def wrong(port, session, view, title, words, row=None, /, **values):
    """Presses an action that has to fail with these words. Returns the view that is shown then."""
    with redirect_stdout(StringIO()):  # the harness would report the failure as unexpected
        reply = press(port, session, view, title, row, **values)
    failed = [effect for effect in reply.get("effects") or [] if effect.get("style") == "failure"]
    assert failed and words in notice(reply), f"{title}: {notice(reply)!r} instead of {words!r}"
    return reply


def refuse(port, session, view, title, row=None):
    """Presses an action and answers its question with Cancel."""
    port.say["response"], before = 0, len(asked(port))
    press(port, session, view, title, row)
    port.say["response"] = 1
    assert len(asked(port)) == before + 1, f"{title} did not ask"


def bar(view):
    return view["root"]["props"]["searchBarAccessory"]


def choose(port, session, view, value):
    return port.act(session, bar(view)["props"]["actionId"], value=value)


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def notice(reply):
    """What a reply tells the user: "Title message"."""
    return " ".join(f"{e.get('title') or ''} {e.get('message') or ''}" for e in reply.get("effects") or [])


def extras(row):
    return [extra["text"] if "text" in extra else extra["tag"]["value"] for extra in row.get("accessories") or []]


def offers(view, row=None):
    ids = item(view, row)["actionIds"] if row else [a["id"] for a in view["actions"]]
    return [a["title"] for a in view["actions"] if a["id"] in ids]


def beside(view, title):
    """The facts at the side of one row."""
    row = next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == title)
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(row) if n["type"].endswith("Metadata.Label")}


def headings(view):
    return [n["props"]["title"] for n in nodes(view["root"]) if n["type"] == "List.Section"]


def says(view):
    """The text of an empty list or of a Detail."""
    root = view["root"]
    if root["type"] == "Detail":
        return root["props"]["markdown"].replace(SLASH, "")
    return " ".join(f"{e['title']} {e['description']}" for e in items(view, "List.EmptyView"))


def fields(view):
    assert view["root"]["type"] == "Form", (view["root"]["type"], says(view))
    return {n["props"]["id"]: n["props"] for n in nodes(view["root"]) if n["props"].get("id")}


def filled(view, **changes):
    """What Tezbar sends for a form in which only `changes` were typed."""
    return {**{key: props.get("value", props.get("defaultValue")) for key, props in fields(view).items()}, **changes}


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def calls(port, method):
    return [params for name, params in port.calls if name == method]


def asked(port):
    return calls(port, "host.dialog.confirm")


def opened(port):
    return [params["target"] for params in calls(port, "host.shell.open")]


def copied(port):
    return calls(port, "host.clipboard.write")[-1]["text"]


BROKEN = [((503, "<h1>down</h1>"), "HTTP 503"), ((200, "no json"), "not valid JSON"), ((429, {}, {"Retry-After": "60"}), "limits")]


def fails_then_recovers(port, site, command, **options):
    """Opens a command while the service is broken in several ways, then again when it works."""
    session = view = None
    for down, words in BROKEN:
        site.down = down
        if session is None:
            session, view = port.open(command, **options)
        else:
            view = press(port, session, view, "Refresh")
        assert words in says(view) and not titles(view), (words, says(view))
        assert "<h1>" not in json.dumps(view)
    site.down = None
    return session, press(port, session, view, "Refresh")


# --- Spiceblow --------------------------------------------------------------------------------

PASSWORD = "s3cret-Ж/pa55"
API = "POST spiceblow.com/spiceblow/api/"
LONG = "длинный 😀 " * 900
PEOPLE = [(1, "Анна", 31, "happy", LONG), (2, "O'Neil", None, None, None), (3, "Борис 50%_off", 7, "sad", "a,\"b\"\nc")]
PEOPLE += [(n, f"Person {n}", 42 if n == 10 else 100 + n, None, None) for n in range(4, 26)]
ORDERS = [(70, 1, 10, "2026-01-02 03:04:05"), (71, 1, 20, "2026-02-02 03:04:05"), (72, 2, 30, "2026-02-03 03:04:05"), (73, None, 40, "2026-01-01 00:00:00")]
HOST = {"host.clipboard.writeFiles": True, "host.clipboard.writeImage": True}


def address(db, password=PASSWORD, name="shop", more=""):
    return f"{'postgresql' if db.postgres else 'mysql'}://tester:{quote(password, safe='')}@127.0.0.1:{db.port}/{name}{more}"


@contextmanager
def server(data, kind):
    db = Database(data / "server", kind, PASSWORD)
    db.fill("people", PEOPLE)
    db.fill("orders", ORDERS)
    db.fill("log", [("first", None), ("second", "b")])
    try:
        yield db
    finally:
        db.close()


def client(data, db, site=None):
    return drive(data, "spiceblow-database", site or Site({}), [PASSWORD, quote(PASSWORD, safe=""), address(db)], HOST)


@contextmanager
def shop(data, kind, site=None):
    """A stand-in database that is added already, with its list of tables open."""
    with server(data, kind) as db, client(data, db, site) as port:
        session, view = port.open("search-database")
        view = press(port, session, view, "Add Database", name="Shop", url_secret=address(db))
        assert "Database Added" in notice(view)
        db.log.clear()
        yield db, port, session, view


def read_only(db):
    return not db.asked("READ WRITE") and not db.writes()


def adding(data, kind):
    with server(data, kind) as db, client(data, db) as port:
        session, view = port.open("search-database")
        assert set(fields(view)) == {"name", "url_secret"}
        view = wrong(port, session, view, "Add Database", "Enter a name", name=" ", url_secret=address(db))
        assert fields(view)["name"]["error"] and not fields(view)["url_secret"]["defaultValue"]
        for bad, words in [("", "Enter a connection string"), ("sqlite://x", "Only postgresql"), ("postgres://u:hun#ter@h/x", "percent-encoded")]:
            view = wrong(port, session, view, "Add Database", words, name="Shop", url_secret=bad)
        assert fields(view)["name"]["defaultValue"] == "Shop" and db.count == 0, "What was typed stays"
        view = wrong(port, session, view, "Add Database", "refused the sign-in", name="Shop", url_secret=address(db, "other"))
        view = wrong(port, session, view, "Add Database", "encrypted connection", name="Shop", url_secret=address(db, more="?sslmode=require"))
        with socket.socket() as unused:
            unused.bind(("127.0.0.1", 0))
            nobody = address(db).replace(str(db.port), str(unused.getsockname()[1]))
            view = wrong(port, session, view, "Add Database", "Could not reach", name="Shop", url_secret=nobody)
        assert "url_secret" in fields(port.open("search-database")[1]), "Nothing is saved yet"
        view = press(port, session, view, "Add Database", name="Shop", url_secret=address(db))
        assert "Database Added" in notice(view)
        assert titles(view) == ["Add New Query", "Add New Graph", "people", "orders", "log"]
    # The next start finds the saved address.
    with server(data / "again", kind) as other, client(data, db) as port:
        session, view = port.open("search-database")
        assert "Database Not Available" in says(view) and "Manage Databases" in offers(view)
        view = press(port, session, view, "Manage Databases")
        assert titles(view) == ["Shop", "Add Database"]
        assert item(view, "Shop")["subtitle"].startswith("postgres://127.0.0.1:" if db.postgres else "mysql://127.0.0.1:")
        form = press(port, session, view, "Update Database", "Shop")
        assert not fields(form)["url_secret"]["defaultValue"]
        view = press(port, session, form, "Update Database", **filled(form, url_secret=address(other)))
        assert "Database Updated" in notice(view)
        view = back(port, session, view)
        assert "people" in titles(view), "The list below is fetched again"


def test_encrypted_postgres_address(data):
    adding(data, "postgres")


def test_encrypted_mysql_address(data):
    adding(data, "mysql")


def browsing(data, kind):
    site = Site({})
    with shop(data, kind, site) as (db, port, session, view):
        view = port.search(session, "PEOP")
        assert titles(view) == ["people"]
        if db.postgres:
            assert titles(port.search(session, "mood")) == ["people"], "Column names are searched too"
        assert "No Results" in says(port.search(session, "нет такого 😀"))
        view = port.search(session, "")
        view = press(port, session, view, "View Rows", "people")
        assert titles(view) == [str(n) for n in range(1, 21)]
        first, second = beside(view, "1"), beside(view, "2")
        assert (first["name"], first["age"], first["mood"], second["age"]) == ("Анна", "31", "happy", "null")
        assert "Related: orders" in first
        view = more(port, session)
        assert titles(view) == [str(n) for n in range(1, 26)]

        # A search by field. The text goes beside the statement, never into it.
        view = choose(port, session, view, "all")
        view = port.search(session, "50%_")
        assert titles(view) == ["3"] and headings(view)
        _, sql, values = db.asked("LIKE")[-1]
        assert "50" not in sql and f"%50{SLASH}%{SLASH}_%" in values and "ORDER BY" in sql, (sql, values)
        for typed in ["' OR 1=1 --", "'; DELETE FROM people; --", "x" * 5000]:
            assert "No Results" in says(port.search(session, typed))
        view = port.search(session, "Анна")
        assert titles(view) == ["1"]
        view = choose(port, session, view, "column/age")
        assert "Nothing to Search" in says(view)
        view = port.search(session, "42")
        assert titles(view) == ["10"]
        assert not site.calls, "Only a search in plain words asks the service"

        # The field and the text are remembered for this table.
        view = press(port, session, back(port, session, view), "View Rows", "people")
        assert (titles(view), view["root"]["props"]["searchText"], bar(view)["props"]["value"]) == (["10"], "42", "column/age")
        view = port.search(session, "")
        assert len(titles(view)) == 20

        view = press(port, session, view, "Count Rows", "1")
        assert "Row Count: 25" in notice(view)
        reply = press(port, session, view, "Export as CSV File", "1")
        assert "25 rows" in notice(reply)
        [file] = calls(port, "host.clipboard.writeFiles")[-1]["paths"]
        text = Path(file).read_text(encoding="utf-8")
        assert text.startswith("id,name,age,mood,note\n1,Анна,31,happy,") and LONG.strip() in text
        assert '3,Борис 50%_off,7,sad,"a,""b""\nc"\n4,Person 4,104,,\n' in text

        # What was used last comes first.
        view = press(port, session, back(port, session, reply), "View Rows", "orders")
        assert titles(view) == ["72", "71", "70", "73"], "Newest first"
        view = press(port, session, back(port, session, view), "Refresh", "people")
        assert titles(view)[2:] == ["orders", "people", "log"]
        assert read_only(db) and db.count <= 3, "Reading uses one connection and changes nothing"


def test_encrypted_postgres_browsing(data):
    browsing(data, "postgres")


def test_encrypted_mysql_browsing(data):
    browsing(data, "mysql")


def changing(data, kind):
    with shop(data, kind) as (db, port, session, view):
        view = press(port, session, view, "View Rows", "people")
        form = press(port, session, view, "Update Row", "2")
        assert (fields(form)["c1"]["defaultValue"], fields(form)["c4"]["defaultValue"]) == ("O'Neil", "")
        form = wrong(port, session, form, "Update Row", "at least one field", **filled(form))
        form = wrong(port, session, form, "Update Row", "required", **filled(form, c0=""))
        assert fields(form)["c0"]["error"]
        name = "Б'); DROP TABLE people; -- ?$1"
        preview = press(port, session, form, "Update Row", **filled(form, c0="2", c1=name, c3="happy"))
        text = says(preview)
        assert "UPDATE" in text and "name: 'O''Neil' → 'Б''); DROP" in text and "mood: NULL → 'happy'" in text and "one row" in text
        refuse(port, session, preview, "Execute Query")
        assert read_only(db), "Nothing happens before the answer"
        view = press(port, session, preview, "Execute Query")
        assert "Changes Made" in notice(view) and beside(view, "2")["name"] == name
        question = asked(port)[-1]
        assert "UPDATE" in question["message"] and "Shop" in question["message"] and question["buttons"] == ["Cancel", "Execute Query"]
        [(number, sql, values)] = db.writes()
        assert "DROP" not in sql and values == [name, "happy", "2" if db.postgres else 2] and sql.count("SET") == 1 and "age" not in sql
        order = [one[1].split(";")[0] for one in db.log if one[0] == number]
        assert order[-1] == "COMMIT" and any("FOR UPDATE" in one for one in order[:-2]) and db.commits() == 1
        view = port.act(session, action(preview, "Execute Query"))
        assert len(db.writes()) == 1, "The same button works once"

        # Somebody else changes the row between the look and the change.
        preview = press(port, session, view, "Delete Row", "5")
        assert "DELETE FROM" in says(preview) and "name: 'Person 5'" in says(preview)
        db.run("UPDATE S.people SET age = 999 WHERE id = 5")
        preview = wrong(port, session, preview, "Delete", "changed since it was shown")
        assert db.run("SELECT age FROM S.people WHERE id = 5") == [(999,)] and len(db.writes()) == 1
        view = back(port, session, preview)
        db.run("DELETE FROM S.people WHERE id = 6")
        gone = press(port, session, view, "Delete Row", "6")
        assert "does not exist any more" in says(gone)
        view = press(port, session, back(port, session, gone), "Refresh", "1")
        assert "6" not in titles(view)

        preview = press(port, session, view, "Delete Row", "7")
        refuse(port, session, preview, "Delete")
        assert db.run("SELECT count(*) FROM S.people WHERE id = 7") == [(1,)]
        view = press(port, session, preview, "Delete")
        assert "Changes Made" in notice(view) and "7" not in titles(view)
        assert db.run("SELECT count(*) FROM S.people") == [(23,)]

        # New rows: the database numbers them, empty fields stay empty.
        form = press(port, session, view, "Insert New Row", "1")
        form = wrong(port, session, form, "Insert Row", "required", **filled(form, c2="5"))
        assert fields(form)["c1"]["error"] and fields(form)["c2"]["defaultValue"] == "5"
        view = press(port, session, press(port, session, form, "Insert Row", **filled(form, c1="Новый 😀")), "Execute Query")
        assert "Changes Made" in notice(view)
        assert db.run("SELECT id, name, age, mood, note FROM S.people ORDER BY id DESC LIMIT 1") == [(26, "Новый 😀", 5, None, None)]
        form = press(port, session, view, "Duplicate Row", "1")
        assert not fields(form)["c0"]["defaultValue"] and fields(form)["c4"]["defaultValue"] == LONG
        view = press(port, session, press(port, session, form, "Duplicate Row", **filled(form)), "Execute Query")
        assert db.run("SELECT id, name, note FROM S.people ORDER BY id DESC LIMIT 1") == [(27, "Анна", LONG)]

        # The database refuses, and says why.
        before = len(db.writes())
        db.trouble = lambda sql: ("23514", f"violates check, not {PASSWORD}") if sql.startswith("DELETE") else None
        preview = wrong(port, session, press(port, session, view, "Delete Row", "8"), "Delete", "violates check")
        assert "Nothing was changed" in json.dumps(preview["effects"])
        # The connection breaks when the change is made final: nobody knows, so nothing is repeated.
        db.trouble = lambda sql: "close" if sql == "COMMIT" else None
        preview = wrong(port, session, preview, "Delete", "Outcome Unknown")
        assert offers(preview) == ["Cancel"] and len(db.writes()) == before + 2
        db.trouble = None
        view = back(port, session, preview)

        # Without a key a row cannot be told apart.
        view = press(port, session, back(port, session, view), "View Rows", "log")
        assert titles(view) == ["first", "second"]
        before = len(db.writes())
        view = wrong(port, session, view, "Delete Row", "no primary key", "first")
        form = press(port, session, view, "Update Row", "first")
        wrong(port, session, form, "Update Row", "no primary key", **filled(form, c0="x"))
        assert len(db.writes()) == before


def test_encrypted_postgres_changing(data):
    changing(data, "postgres")


def test_encrypted_mysql_changing(data):
    changing(data, "mysql")


def queueing(data, kind):
    with shop(data, kind) as (db, port, session, view):
        view = press(port, session, view, "View Rows", "people")
        view = press(port, session, press(port, session, view, "Delete Row", "10"), "Add to Transaction")
        assert "Added to the Transaction" in notice(view) and "Run 1 Transaction Query" in offers(view, "1")
        form = press(port, session, view, "Update Row", "11")
        view = press(port, session, press(port, session, form, "Update Row", **filled(form, c2="1")), "Add to Transaction")
        assert read_only(db)
        # It waits in every list, and over a restart.
        view = back(port, session, view)
        assert "Run 2 Transaction Queries" in offers(view, "people")
        with client(data, db) as again:
            other, second = again.open("search-database")
            assert "Run 2 Transaction Queries" in offers(second, "people")
        preview = press(port, session, view, "Run 2 Transaction Queries", "people")
        assert "DELETE" in says(preview) and "UPDATE" in says(preview) and "Add to Transaction" not in offers(preview)
        refuse(port, session, preview, "Run Transaction")
        assert read_only(db)
        view = press(port, session, preview, "Run Transaction")
        assert "2 rows changed" in notice(view) and "Run 2 Transaction Queries" not in offers(view, "people")
        assert db.commits() == 1 and len({one[0] for one in db.writes()}) == 1, "All in one transaction"
        assert db.run("SELECT id, age FROM S.people WHERE id IN (10, 11)") == [(11, 1)]

        # Several chosen rows. The second change fails, so the first is taken back.
        view = press(port, session, view, "View Rows", "people")
        view = press(port, session, press(port, session, view, "Select Row", "12"), "Select Row", "13")
        preview = press(port, session, view, "Delete 2 Selected Rows", "1")
        assert says(preview).count("DELETE FROM") == 2
        seen = []
        db.trouble = lambda sql: ("23503", "still referenced") if sql.startswith("DELETE") and (seen.append(1) or len(seen) == 2) else None
        preview = wrong(port, session, preview, "Delete", "still referenced")
        assert len(seen) == 2 and db.run("SELECT count(*) FROM S.people WHERE id IN (12, 13)") == [(2,)]
        db.trouble = None
        view = press(port, session, preview, "Add to Transaction")
        db.run("DELETE FROM S.people WHERE id = 13")
        stale = press(port, session, view, "Run 2 Transaction Queries", "1")
        assert "does not exist any more" in says(stale)
        view = back(port, session, stale)
        refuse(port, session, view, "Empty Transaction State", "1")
        view = press(port, session, view, "Empty Transaction State", "1")
        assert "Transaction Emptied" in notice(view) and not any("Transaction" in title for title in offers(view, "1"))
        assert db.run("SELECT count(*) FROM S.people WHERE id = 12") == [(1,)]


def test_encrypted_postgres_transaction(data):
    queueing(data, "postgres")


def test_encrypted_mysql_transaction(data):
    queueing(data, "mysql")


def looking(data, kind):
    with shop(data, kind) as (db, port, session, view):
        view = press(port, session, view, "View Rows", "people")
        details = press(port, session, view, "View Details", "1")
        assert titles(details) == ["id", "name", "age", "mood", "note"] and item(details, "name")["subtitle"] == "Анна"
        details = press(port, session, details, "Copy Column Value", "note")
        assert "Value Copied" in notice(details)
        assert copied(port) == LONG, "The list keeps only the beginning"
        whole = press(port, session, details, "View", "note")
        assert LONG.strip() in says(whole)
        details = back(port, session, whole)
        details = port.search(session, "анна")
        assert titles(details) == ["name"]
        view = back(port, session, details)
        # Links between tables work in both directions, and only with a value.
        linked = press(port, session, view, "Open “orders”", "1")
        assert titles(linked) == ["71", "70"] and db.asked("customer")[-1][2] == ["1" if db.postgres else 1]
        owner = press(port, session, linked, "Open “people”", "70")
        assert titles(owner) == ["1"] and beside(owner, "1")["name"] == "Анна"
        view = back(port, session, back(port, session, owner))
        view = press(port, session, back(port, session, view), "View Rows", "orders")
        wrong(port, session, view, "Open “people”", "is empty in this row", "73")
        assert read_only(db)


def test_encrypted_postgres_details_and_links(data):
    looking(data, "postgres")


def test_encrypted_mysql_details_and_links(data):
    looking(data, "mysql")


def test_encrypted_database_failures(data):
    with shop(data, "postgres") as (db, port, session, view):
        db.drop()
        assert "people" in titles(press(port, session, view, "Refresh", "people")), "A connection that was closed meanwhile is opened again"
        view = press(port, session, port.search(session, ""), "View Rows", "people")
        db.down = True
        db.drop()
        view = press(port, session, view, "Refresh", "1")
        assert not titles(view) and "Refresh" in offers(view) and says(view), "A broken connection is said"
        db.down = False
        view = press(port, session, view, "Refresh")
        assert len(titles(view)) == 20
        db.trouble = lambda sql: ("42501", f"permission denied for {PASSWORD}") if 'FROM "public"."people"' in sql else None
        view = press(port, session, view, "Refresh", "1")
        assert "permission denied for •••" in says(view)
        db.trouble = lambda sql: ("57014", "canceling statement") if "::text" in sql else None
        assert "too long to answer" in says(press(port, session, view, "Refresh"))
        db.trouble = None
        assert len(titles(port.search(session, ""))) == 20


JOIN = "SELECT p.id, p.name, o.id AS number, o.total FROM people p JOIN orders o ON o.customer = p.id"
JOINED = [("id", "people", "id", "int"), ("name", "people", "name", "text"), ("number", "orders", "id", "int"), ("total", "orders", "total", "int")]


def stream(sql):
    return 200, "".join(f"data: {json.dumps({'sqlCode': part})}\n\n" for part in [sql[:6], sql])


def asking(data, kind):
    made, clauses = ["DELETE FROM people", JOIN], ["WHERE nothing = 1", "WHERE name = 'Анна';"]
    site = Site({API + "checkLicense": {"hasLicense": True},
                 API + "generateSqlQuery": lambda *_: stream(made.pop(0)),
                 API + "generateFilterFromText": lambda *_: {"sqlClause": clauses.pop(0) if len(clauses) > 1 else clauses[0]}})
    with shop(data, kind, site) as (db, port, session, view):
        db.queries[JOIN] = JOINED
        form = press(port, session, view, "Add", "Add New Query")
        assert fields(form)["schemas"]["defaultValue"] == [db.schema]
        form = wrong(port, session, form, "Generate SQL Query", "Describe the query", **filled(form, prompt=" "))
        done = press(port, session, form, "Generate SQL Query", **filled(form, prompt="люди и заказы 😀"))
        assert JOIN in says(done) and "using “id”" in says(done)
        first, second = site.sent("generateSqlQuery")
        assert first["prompt"] == "люди и заказы 😀" and "CREATE TABLE" in first["schema"] and first["databaseType"] == kind and not first["previousOutputs"]
        assert second["previousOutputs"][0]["output"] == "DELETE FROM people" and second["previousOutputs"][0]["error"]
        assert PASSWORD not in json.dumps(site.calls, ensure_ascii=False) and "127.0.0.1:" not in json.dumps([first, second])
        assert read_only(db), "A statement of the service that changes rows is not run"
        view = press(port, session, done, "Save Query")
        assert "Query Saved" in notice(view) and sorted(titles(view)) == ["1", "1", "2"]
        assert beside(view, "2")["total"] == "30"

        # A search in plain words. The first condition is refused, the second fits.
        view = port.search(session, "заказы Анны")
        assert titles(view) == ["1", "1"] and "name = 'Анна'" in headings(view)[0]
        tries = site.sent("generateFilterFromText")
        assert len(tries) == 2 and tries[1]["previousOutputs"][0]["error"] and tries[0]["searchText"] == "заказы Анны"
        assert [column["columnName"] for column in tries[0]["tableInfo"]["columns"]] == ["id", "name", "number", "total"]
        for down, words in BROKEN:
            site.down = down
            view = press(port, session, view, "Refresh")
            assert words in says(view) and "<h1>" not in json.dumps(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["1", "1"]

        # A joined row belongs to two tables.
        both = press(port, session, view, "Delete Row", "1")
        assert says(both).count("DELETE FROM") == 2
        view = back(port, session, both)
        preview = press(port, session, view, "Delete Row in “orders”", "1")
        assert says(preview).count("DELETE FROM") == 1
        press(port, session, preview, "Delete")
        assert db.run("SELECT count(*) FROM S.orders WHERE customer = 1") == [(1,)] and db.run("SELECT count(*) FROM S.people") == [(25,)]


def test_encrypted_postgres_questions(data):
    asking(data, "postgres")


def test_encrypted_mysql_questions(data):
    asking(data, "mysql")


def test_encrypted_saved_queries(data):
    site = Site({API + "checkLicense": {"hasLicense": False}, API + "generateSqlQuery": lambda *_: stream(JOIN)})
    names = 'SELECT name FROM "public"."people" WHERE id < 3'
    with shop(data, "postgres", site) as (db, port, session, view):
        db.queries.update({JOIN: JOINED, names: [("name", "people", "name", "text")]})
        form = press(port, session, view, "Add", "Add New Query")
        form = wrong(port, session, form, "Generate SQL Query", "Licence Needed", **filled(form, prompt="x"))
        site.table[API + "checkLicense"] = {"hasLicense": True}
        view = press(port, session, press(port, session, form, "Generate SQL Query", **filled(form, prompt="Покупатели")), "Save Query")
        view = back(port, session, view)
        assert titles(view)[2] == "Покупатели" and "custom query" in extras(item(view, "Покупатели"))
        press(port, session, view, "Copy Query", "Покупатели")
        assert copied(port) == JOIN

        # A query can be changed by hand. A broken one is not saved.
        form = press(port, session, view, "Update Query", "Покупатели")
        assert fields(form)["sql"]["defaultValue"] == JOIN and fields(form)["best"]["defaultValue"] == "id"
        form = wrong(port, session, form, "Save Query", "The Query Failed", **filled(form, sql="DROP TABLE people"))
        assert fields(form)["sql"]["defaultValue"] == "DROP TABLE people"
        view = press(port, session, form, "Save Query", **filled(form, prompt="Имена", sql=names + " ;\n", best="name"))
        assert titles(view) == ["Анна", "O'Neil"]
        # Its rows have no key, so they cannot be changed.
        view = wrong(port, session, view, "Delete Row", "has to return the column “id”", "Анна")
        view = back(port, session, view)
        assert titles(view)[2:4] == ["Имена", "people"]
        view = press(port, session, view, "Run Query", "Имена")
        assert titles(view) == ["Анна", "O'Neil"]
        view = back(port, session, view)
        refuse(port, session, view, "Delete Query", "Имена")
        view = press(port, session, view, "Delete Query", "Имена")
        assert "Query Deleted" in notice(view) and "Имена" not in titles(view)
        assert read_only(db)


PNG = b"\x89PNG\r\n\x1a\n" + bytes(20)


def test_encrypted_graphs(data):
    query = "SELECT substr(created_at, 1, 7) AS time_bucket, count(*) AS count, 'all' AS category FROM orders GROUP BY 1 ORDER BY 1"
    bad = "SELECT count(*) AS count FROM orders"
    made = [bad, query]
    pictures = ["data:image/png;base64," + base64.b64encode(PNG).decode(), "https://pictures.example/graph.png"]
    site = Site({API + "checkLicense": {"hasLicense": True}, API + "generateSqlQuery": lambda *_: stream(made.pop(0)),
                 API + "generateGraphUrl": lambda *_: {"url": pictures.pop(0) if len(pictures) > 1 else pictures[0]},
                 "GET pictures.example/graph.png": lambda *_: (200, PNG)})
    with shop(data, "postgres", site) as (db, port, session, view):
        db.queries.update({bad: [("count", None, None, "int")], query: [("time_bucket", None, None, "text"), ("count", None, None, "int"), ("category", None, None, "text")]})
        form = press(port, session, view, "Add", "Add New Graph")
        done = press(port, session, form, "Generate SQL Query", **filled(form, prompt="заказы по месяцам"))
        assert "time_bucket" in site.sent("generateSqlQuery")[1]["previousOutputs"][0]["error"]
        view = press(port, session, done, "Save Query")
        assert "Query Saved" in notice(view) and "data:image/png" in view["root"]["props"]["markdown"]
        rows = site.sent("generateGraphUrl")[0]["rowsData"]
        assert rows["labels"] == ["2026-01", "2026-02"] and rows["datasets"][0]["data"] == [2.0, 2.0] and rows["datasets"][0]["label"] == "all"
        for _ in range(2):  # a picture in the answer, then one on the web
            view = press(port, session, view, "Copy Image to Clipboard")
            assert "Image Copied" in notice(view)
            assert Path(calls(port, "host.clipboard.writeImage")[-1]["path"]).read_bytes() == PNG
            view = press(port, session, view, "Refresh")
        site.down = 503, "<h1>x</h1>"
        broken = press(port, session, view, "Refresh")
        assert "HTTP 503" in says(broken)
        site.down = None
        db.run("DELETE FROM S.orders")
        view = press(port, session, broken, "Refresh")
        assert "No Data" in says(view)
        form = press(port, session, view, "Update Query")
        assert fields(form)["sql"]["defaultValue"] == query
        view = back(port, session, form)
        assert "graph" in extras(item(back(port, session, view), "заказы по месяцам"))


def test_encrypted_several_databases(data):
    with shop(data, "postgres") as (db, port, session, view):
        form = choose(port, session, view, "add")
        view = press(port, session, form, "Add Database", name="Второй", url_secret=address(db, name="other"))
        shown = {node["props"]["title"]: node["props"]["value"] for node in nodes(bar(view)) if "title" in node["props"]}
        assert list(shown) == ["Shop", "Второй", "Add New Database", "Manage Databases"] and bar(view)["props"]["value"] == shown["Второй"]
        # Changes wait for the database they were made for.
        view = press(port, session, view, "View Rows", "people")
        view = back(port, session, press(port, session, press(port, session, view, "Delete Row", "4"), "Add to Transaction"))
        assert "Run 1 Transaction Query" in offers(view, "people")
        view = choose(port, session, view, shown["Shop"])
        assert "Run 1 Transaction Query" not in offers(view, "people")

        view = choose(port, session, view, "manage")
        assert titles(view) == ["Shop", "Второй", "Add Database"] and extras(item(view, "Shop")) == ["in use"]
        form = press(port, session, view, "Update Database", "Второй")
        form = wrong(port, session, form, "Update Database", "already saved as “Shop”", **filled(form, url_secret=address(db)))
        view = press(port, session, form, "Update Database", **filled(form, name="Copy 😀"))
        assert "Database Updated" in notice(view) and titles(view) == ["Shop", "Copy 😀", "Add Database"], "An empty address keeps the saved one"
        lower = press(port, session, view, "Use This Database", "Copy 😀")
        assert "Database Chosen" in notice(lower) and "Run 1 Transaction Query" in offers(lower, "people")
        view = choose(port, session, lower, "manage")
        refuse(port, session, view, "Delete Database", "Copy 😀")
        view = press(port, session, view, "Delete Database", "Copy 😀")
        assert "Database Deleted" in notice(view) and titles(view) == ["Shop", "Add Database"]
        view = press(port, session, view, "Delete Database", "Shop")
        assert set(fields(back(port, session, view))) == {"name", "url_secret"}, "Without a database the first screen asks for one"
        assert read_only(db)


# --- Gitpod -----------------------------------------------------------------------------------

HUB, ONA = "ghp_secret-hub-token", "ona_secret-token"
GRAPH = "POST api.github.com/graphql"
SERVICE = "POST app.gitpod.io/api/gitpod.v1."
ME = "0190aaaa-0000-7000-8000-000000000001"
KEYS = {"githubToken": HUB, "access_token": ONA}


def repository(number, full, **changes):
    owner, name = full.split("/")
    return {"id": f"R{number}", "nameWithOwner": full, "name": name, "owner": {"login": owner, "avatarUrl": "https://avatars.example/a.png"}, "stargazerCount": number,
            "defaultBranchRef": {"name": "main"}, "latestRelease": {"tagName": "v2"}, "issues": {"totalCount": 1}, "pullRequests": {"totalCount": 5}, "settings": {"byteSize": 9}, **changes}


def hub(query, body):
    """GitHub's answer to either of the two questions."""
    wanted = body["variables"]
    if "viewer" in wanted:
        found = [repository(3, "acme/web"), repository(0, "me/test", latestRelease=None, settings=None)]
        data = {"search": {"nodes": [one for one in found if "web" not in wanted["query"] or one["name"] == "web"]}}
        if wanted["viewer"]:
            data["viewer"] = {"login": "me", "organizations": {"nodes": [{"login": "acme"}]}}
        return {"data": data}
    data, home = {}, {"nameWithOwner": "acme/web"}
    if wanted["withBranches"]:
        data["branches"] = {"refs": {"nodes": [{"name": "fix/вход #1", "compare": {"aheadBy": 2, "behindBy": 1}}, {"name": "main", "compare": {"aheadBy": 0, "behindBy": 0}}]}}
    if wanted["withPulls"]:
        pull = {"id": "P1", "title": "Починить вход 😀", "permalink": "https://github.com/acme/web/pull/7", "number": 7, "isDraft": False, "body": "**Текст**", "updatedAt": "2020-01-01T00:00:00Z",
                "repository": home, "author": {"login": "anna"}, "comments": {"totalCount": 2}, "reviewThreads": {"nodes": []}, "reviews": {"nodes": []},
                "commits": {"nodes": [{"commit": {"statusCheckRollup": {"state": "SUCCESS"}}}]}, "reviewDecision": "APPROVED"}
        data["pulls"] = {"nodes": [pull, {**pull, "id": "P2", "number": 6, "merged": True, "title": "Old"}, {**pull, "id": "P3", "permalink": "javascript:alert(1)"}]}
    if wanted["withIssues"]:
        data["issues"] = {"nodes": [{"id": "I1", "title": "Ошибка", "url": "https://github.com/acme/web/issues/5", "number": 5, "body": "x", "updatedAt": "2020-01-01T00:00:00Z", "repository": home, "author": None, "comments": {"totalCount": 0}}]}
    return {"data": data}


def place(number, name, phase, **status):
    return {"id": f"0190bbbb-{number:04}", "metadata": {"name": name, "organizationId": "org-1", "createdAt": "2020-01-01T00:00:00Z", "originalContextUrl": "https://github.com/acme/web/tree/main"},
            "status": {"phase": f"ENVIRONMENT_PHASE_{phase}", "content": {"git": {"branch": "main"}}, **status}}


def ona(places, **table):
    """The service behind Gitpod. Starting and stopping changes `places`."""
    def phase(body, word):
        next(one for one in places if one["id"] == body["environmentId"])["status"]["phase"] = f"ENVIRONMENT_PHASE_{word}"
        return {}

    def created(_, body):
        places.append(place(9, "новое", "CREATING"))
        return {"environment": places[-1]}

    def listed(_, body):
        assert body["filter"]["creatorIds"] == [ME]
        half = len(places) // 2
        return {"environments": places[half:], "pagination": {}} if body["pagination"]["token"] else {"environments": places[:half], "pagination": {"nextToken": "p2"}}

    answers = {
        "IdentityService/GetAuthenticatedIdentity": {"subject": {"id": ME}},
        "EnvironmentService/ListEnvironments": listed,
        "EnvironmentService/ListEnvironmentClasses": {"environmentClasses": [{"id": "c-small", "displayName": "Small"}, {"id": "c-regular", "displayName": "Regular"}, {"id": "c-large", "displayName": "Large"}]},
        "EnvironmentService/CreateEnvironment": created,
        "EnvironmentService/StartEnvironment": lambda _, body: phase(body, "STARTING"),
        "EnvironmentService/StopEnvironment": lambda _, body: phase(body, "STOPPING"),
        "EditorService/ListEditors": {"editors": [{"id": "e-web", "name": "VS Code Browser"}, {"id": "e-desktop", "name": "VS Code"}]},
        "EditorService/ResolveEditorURL": lambda _, body: {"url": "https://editor.example/open" if body["editorId"] == "e-web" else f"vscode://gitpod.gitpod-flex/{body['environmentId']}"},
        **table}
    return Site({GRAPH: hub, **{SERVICE + name: answer for name, answer in answers.items()}})


def test_gitpod_contexts(data):
    site = ona([])
    keys = {"githubToken": HUB}
    with drive(data, "gitpod", site, [HUB, ONA]) as port:
        session, view = port.open("open_in_gitpod")
        assert "GitHub Token Needed" in says(view) and set(offers(view)) == {"Open Settings", "Refresh", "Create a GitHub Token"}
        press(port, session, view, "Open Settings")
        assert calls(port, "host.settings.open") and not site.calls

        session, view = port.open("open_in_gitpod", preferences=keys)
        assert titles(view) == ["Empty Workspace", "web", "test"] and headings(view) == ["Found Repositories"]
        assert extras(item(view, "web")) == ["v2", "1 issue", "5 PRs", "S", ".gitpod.yml"] and item(view, "web")["subtitle"] == "★ 3"
        assert site.calls[0][2]["authorization"] == f"Bearer {HUB}" and site.sent("graphql")[0]["variables"]["viewer"] is True
        assert [node["props"]["value"] for node in nodes(bar(view)) if "title" in node["props"]] == ["", "user:me org:acme", "user:me", "org:acme"]
        view = choose(port, session, view, "org:acme")
        view = port.search(session, "web")
        assert site.sent("graphql")[-1]["variables"] == {"query": "org:acme web fork:true", "count": 10, "viewer": False}
        assert titles(view) == ["Empty Workspace", "web"] and headings(view) == ["Search Results"]
        view = press(port, session, view, "Add Repo to Recents", "web")
        assert "Added to Recents: “acme/web”" in notice(view) and headings(view) == ["Recent Repositories"]
        view = press(port, session, view, "Open Repo in GitHub", "web")
        assert opened(port) == ["https://github.com/acme/web"]

        view = press(port, session, view, "Get In", "web")
        assert headings(view) == ["Branches", "Pull Requests", "Issues"]
        assert titles(view) == ["fix/вход #1", "main", "Починить вход 😀", "Ошибка"], "Merged and foreign ones are left out"
        assert extras(item(view, "fix/вход #1"))[0] == "1 ahead, 2 behind" and extras(item(view, "main"))[0] == "Identical"
        found = extras(item(view, "Починить вход 😀"))
        assert found[:3] == ["Checks passed", "Approved", "2 comments"] and found[-1] == "@anna" and found[3].endswith("years ago")
        view = press(port, session, view, "View PR in GitHub", "Починить вход 😀")
        assert opened(port)[-1] == "https://github.com/acme/web/pull/7"
        shown = press(port, session, view, "Show Branch Preview", "main")
        assert shown["root"]["props"]["isShowingDetail"] and beside(shown, "fix/вход #1")["Branch Status"] == "1 ahead, 2 behind"
        view = press(port, session, shown, "Hide Issue Preview", "Ошибка")
        assert not view["root"]["props"]["isShowingDetail"]

        # Without an access token the page of Gitpod starts the workspace.
        reply = press(port, session, view, "Open Branch in Gitpod", "fix/вход #1")
        assert "Launching Your Workspace" in notice(reply)
        assert unquote(opened(port)[-1]) == "https://app.ona.com/#https://github.com/acme/web/tree/fix/вход #1" and "%231" in opened(port)[-1]
        view = port.search(session, "/p /me вход")
        wanted = site.sent("graphql")[-1]["variables"]
        assert (wanted["withPulls"], wanted["withIssues"], wanted["withBranches"], wanted["count"]) == (True, False, False, 10)
        assert wanted["pulls"] == "is:pr repo:acme/web author:@me archived:false вход" and headings(view) == ["Pull Requests"]
        view = back(port, session, view)
        view = port.search(session, "")
        assert headings(view)[:2] == ["Recent Contexts", "Recent Repositories"] and titles(view)[1:4] == ["fix/вход #1", "Починить вход 😀", "web"]
        view = press(port, session, view, "Remove from Recents", "fix/вход #1")
        assert "fix/вход #1" not in titles(view)

        # What was found before is shown at once and replaced by the next refresh, once.
        before = len(site.calls)
        view = press(port, session, view, "Get In", "web")
        assert len(titles(view)) == 4 and len(site.calls) == before
        port.refresh(session)
        port.refresh(session)
        assert len(site.calls) == before + 1
        # The filter is still there next time, and a filter that no longer works can be left.
        _, view = port.open("open_in_gitpod", preferences=keys)
        assert bar(view)["props"]["value"] == "org:acme" and "Recent Repositories" in headings(view)
        gone = {"data": {"search": None}, "errors": [{"message": "cannot be searched", "path": ["search"]}]}
        site.table[GRAPH] = lambda query, body: gone if "org:acme" in body["variables"].get("query", "") else hub(query, body)
        session, view = port.open("open_in_gitpod", preferences=keys)
        assert "cannot be searched" in says(view)
        view = press(port, session, view, "Search All Repositories")
        assert bar(view)["props"]["value"] == "" and "web" in titles(view)
        assert "web" in titles(port.open("open_in_gitpod", preferences=keys)[1])


def test_gitpod_creates_workspaces(data):
    site = ona([place(1, "старое", "RUNNING")])
    with drive(data, "gitpod", site, [HUB, ONA]) as port:
        session, view = port.open("open_in_gitpod", preferences=KEYS)
        reply = press(port, session, view, "Trigger Workspace", "web")
        assert headings(reply) == ["Active Workspaces", "Progressing Workspaces"] and titles(reply) == ["старое", "новое"]
        [made] = site.sent("CreateEnvironment")
        assert made["spec"] == {"machine": {"class": "c-regular"}, "content": {"initializer": {"specs": [{"contextUrl": {"url": "https://github.com/acme/web"}}]}}}
        assert not opened(port), "Nothing opens in the browser"
        view = back(port, session, reply)
        form = press(port, session, view, "Configure Workspace", "Empty Workspace")
        view = press(port, session, form, "Set Repository Preferences", **filled(form, preferredEditorClass="g1-large"))
        assert "Preferences Saved" in notice(view) and extras(item(view, "Empty Workspace")) == ["L"]
        press(port, session, view, "Start an Empty Workspace", "Empty Workspace")
        assert site.sent("CreateEnvironment")[-1]["spec"]["machine"]["class"] == "c-large"

        # A start that fails is told and not repeated.
        site.table[SERVICE + "EnvironmentService/CreateEnvironment"] = 503, "x"
        session, view = port.open("open_in_gitpod", preferences=KEYS)
        before = len(site.sent("CreateEnvironment"))
        wrong(port, session, view, "Trigger Workspace", "HTTP 503", "web")
        assert len(site.sent("CreateEnvironment")) == before + 1
        session, view = port.open("open_in_gitpod", preferences={**KEYS, "gitpodUrl": "http://plain.example"})
        wrong(port, session, view, "Trigger Workspace", "Check the Gitpod Address", "web")
        assert not any("plain.example" in key for key, *_ in site.calls)


def test_gitpod_github_failures(data):
    site = ona([])
    with drive(data, "gitpod", site, [HUB, ONA]) as port:
        session, view = fails_then_recovers(port, site, "open_in_gitpod", preferences={"githubToken": HUB})
        assert "web" in titles(view)
        for answer, words, settings in [((401, {}), "GitHub Token Not Accepted", True), ((403, {}, {"X-RateLimit-Remaining": "0"}), "Too Many Requests", False),
                                        ({"data": None, "errors": [{"type": "INSUFFICIENT_SCOPES"}]}, "Lacks a Permission", True), ({"errors": [{"message": "bad"}]}, "GitHub Could Not Answer bad", False)]:
            site.table[GRAPH] = answer
            view = port.search(session, words[:3])
            assert words in says(view) and ("Open Settings" in offers(view)) == settings, says(view)
            assert view["root"]["props"]["__hasServerSearch"], "The search field stays"
        site.table[GRAPH] = {"data": {"search": {"nodes": []}, "viewer": {"login": "me"}}}
        assert titles(press(port, session, view, "Refresh")) == ["Empty Workspace"]


def test_gitpod_workspaces(data):
    places = [place(1, "Рабочее 😀", "RUNNING"), place(2, "", "STOPPED"), place(3, "третье", "STARTING", failureMessage=["no\ndisk"]), place(4, "gone", "DELETED"), {"id": "../x"}]
    site = ona(places)
    apps = [{"name": "Visual Studio Code"}]
    with drive(data, "gitpod", site, [HUB, ONA], {"host.apps.list": lambda _: apps}) as port:
        session, view = port.open("gitpod_dashboard")
        assert "Gitpod Access Token Needed" in says(view) and "Open Settings" in offers(view) and not site.calls
        session, view = fails_then_recovers(port, site, "gitpod_dashboard", preferences=KEYS)
        assert headings(view) == ["Active Workspaces", "Progressing Workspaces", "Inactive Workspaces"]
        assert titles(view) == ["Рабочее 😀", "третье", "acme/web/tree/main"], "Pages are joined, broken ones left out"
        assert extras(item(view, "третье")) == ["no disk", "main", "starting"] and offers(view, "третье") == ["Refresh"]
        assert item(view, "Рабочее 😀")["subtitle"].endswith("years ago")
        assert titles(port.search(session, "рабочее")) == ["Рабочее 😀"]
        view = port.search(session, "")

        view = press(port, session, view, "Open Workspace", "Рабочее 😀")
        assert "It opens in VS Code" in notice(view)
        assert opened(port) == ["vscode://gitpod.gitpod-flex/0190bbbb-0001"]
        assert site.sent("ResolveEditorURL") == [{"editorId": "e-desktop", "environmentId": "0190bbbb-0001", "organizationId": "org-1"}]
        apps.clear()
        view = press(port, session, view, "Open Workspace", "Рабочее 😀")
        assert "VS Code Not Found" in notice(view)
        assert opened(port)[-1] == "https://editor.example/open"

        view = press(port, session, view, "Stop Workspace", "Рабочее 😀")
        assert "Stopping Your Workspace" in notice(view) and "Рабочее 😀" in titles(view) and headings(view)[0] == "Progressing Workspaces"
        view = press(port, session, view, "Start Workspace", "acme/web/tree/main")
        assert site.sent("StartEnvironment") == [{"environmentId": "0190bbbb-0002"}] and site.sent("StopEnvironment") == [{"environmentId": "0190bbbb-0001"}]
        places[0]["status"]["phase"] = "ENVIRONMENT_PHASE_RUNNING"
        assert "Active Workspaces" in headings(port.refresh(session)), "The list keeps itself current"

        site.table[SERVICE + "EditorService/ResolveEditorURL"] = {"url": "file:///etc/passwd"}
        view = port.refresh(session)
        before = len(opened(port))
        view = wrong(port, session, view, "Open Workspace", "no address that can be opened", "Рабочее 😀")
        assert len(opened(port)) == before
        site.table[SERVICE + "EnvironmentService/StopEnvironment"] = 400, {"message": f"locked by {ONA}"}
        wrong(port, session, view, "Stop Workspace", "locked by …", "Рабочее 😀")
        site.table[SERVICE + "IdentityService/GetAuthenticatedIdentity"] = 401, {}
        _, view = port.open("gitpod_dashboard", preferences=KEYS)
        assert "Gitpod Token Not Accepted" in says(view) and "Open Settings" in offers(view)

        site.table[SERVICE + "IdentityService/GetAuthenticatedIdentity"] = {"subject": {"id": ME}}
        session, view = port.open("gitpod_dashboard", preferences={**KEYS, "preferredEditor": "ssh"})
        press(port, session, view, "Open Workspace", "Рабочее 😀")
        assert opened(port)[-1] == "ssh://0190bbbb-0001.ona.environment"


def test_gitpod_feedback(data):
    target = "POST raycast-extension-feedback.vercel.app/api-v1"
    site = Site({target: {"ok": True}})
    with drive(data, "gitpod", site) as port:
        session, view = port.open("feedback_form")
        assert set(fields(view)) == {"command", "title", "comment", "type", "tags"}
        view = wrong(port, session, view, "Submit Feedback", "required", **filled(view, comment="Текст"))
        assert fields(view)["title"]["error"] and fields(view)["comment"]["defaultValue"] == "Текст"
        port.say["response"] = 0
        press(port, session, view, "Submit Feedback", **filled(view, title="Привет 😀"))
        assert asked(port) and not site.calls, "Nothing is sent before the answer"
        port.say["response"] = 1
        site.down = 503, "<h1>x</h1>"
        view = wrong(port, session, view, "Submit Feedback", "HTTP 503", **filled(view, title="Привет 😀"))
        assert len(site.calls) == 1 and fields(view)["title"]["defaultValue"] == "Привет 😀", "Sent once, and the text stays"
        site.down = None
        view = press(port, session, view, "Submit Feedback", **filled(view, tags=["bug", "question"]))
        assert "Feedback Sent" in notice(view) and not fields(view)["title"]["defaultValue"]
        assert site.sent("api-v1")[-1] == {"command": "Open Context in Gitpod", "title": "Привет 😀", "comment": "Текст", "type": "Issue", "tags": "bug,question"}


def test_gitpod_menu(data):
    places = [place(1, "Рабочее 😀", "RUNNING"), place(2, "спит", "STOPPED"), place(3, "третье", "STARTING")]
    site = ona(places)
    effects = {"host.tray.set": {"ok": True}, "host.tray.remove": True, "host.background.retain": {"retained": True}, "host.background.release": True,
               "host.notifications.show": True, "host.apps.list": [{"name": "Visual Studio Code"}]}

    def menu(port):
        return {entry["id"]: entry for entry in calls(port, "host.tray.set")[-1]["items"]}

    def click(port, name, **more):
        return port.request("background.event", resourceId="menubar", actionId=name, **more)

    with drive(data, "gitpod", site, [HUB, ONA], effects) as port:
        _, reply = port.open("menubar", preferences=KEYS)
        assert reply["mode"] == "no-view"
        shown = menu(port)
        assert shown["w-0190bbbb-0001"]["title"].startswith("Рабочее 😀 · ") and shown["w-0190bbbb-0003"]["enabled"] is False
        order = list(shown)
        assert order.index("active") < order.index("w-0190bbbb-0001") < order.index("recent") < order.index("w-0190bbbb-0002") < order.index("empty")
        assert (LANE / "gitpod" / calls(port, "host.tray.set")[-1]["icon"]).is_file()
        assert calls(port, "host.background.retain") == [{"key": "menubar", "durable": True, "data": {}}], "No token is kept for the next start"
        for name in ["dashboard", "projects", "settings", "docs"]:
            click(port, name)
        assert opened(port) == ["https://app.ona.com/", "https://app.ona.com/projects", "https://app.ona.com/settings/profile", "https://ona.com/docs"]
        click(port, "preferences")
        assert calls(port, "host.settings.open")
        click(port, "w-0190bbbb-0001")
        assert opened(port)[-1] == "vscode://gitpod.gitpod-flex/0190bbbb-0001"
        click(port, "w-0190bbbb-0002")
        assert len(site.sent("StartEnvironment")) == 1 and menu(port)["w-0190bbbb-0002"]["enabled"] is False
        click(port, "empty")
        assert len(site.sent("CreateEnvironment")) == 1 and "w-0190bbbb-0009" in menu(port)
        site.table[SERVICE + "EnvironmentService/CreateEnvironment"] = 503, "x"
        click(port, "empty")
        assert "HTTP 503" in calls(port, "host.notifications.show")[-1]["body"] and len(site.sent("CreateEnvironment")) == 2
        site.down = 503, "x"
        click(port, "refresh")
        assert menu(port)["trouble"]["title"] == "Service Trouble" and "dashboard" in menu(port)
        site.down = None
        click(port, "refresh")
        assert "trouble" not in menu(port) and "w-0190bbbb-0001" in menu(port)
        click(port, "turn-off")
        assert calls(port, "host.background.release") == [{"key": "menubar"}] and calls(port, "host.tray.remove") == [{"resourceId": "menubar"}]
        click(port, "refresh", error="Unknown menu")
    # After a restart there is no token until a command runs.
    with drive(data, "gitpod", site, [HUB, ONA], effects) as port:
        port.request("background.activate", key="menubar", data={})
        assert next(iter(menu(port))) == "dashboard"
        session, _ = port.open("gitpod_dashboard", preferences=KEYS)
        for _ in range(100):
            if "w-0190bbbb-0001" in menu(port):
                break
            time.sleep(0.05)
            port.refresh(session)
        assert "w-0190bbbb-0001" in menu(port)


if __name__ == "__main__":
    run(globals())
