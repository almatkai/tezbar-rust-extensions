"""The same extension against a real PostgreSQL. Not a part of the normal run: the sandbox of the
tests on the Mac cannot start one. By hand, on a computer that has the programs of PostgreSQL:

    python3 tests/real_postgres.py <folder with the fixture builds> <folder with initdb and postgres>

It makes a server of its own in a temporary folder, reachable only from this computer and on a free
port, and removes it at the end. It never looks for a server that is there already.
"""
import os
from pathlib import Path
import socket
import subprocess
import sys
from tempfile import TemporaryDirectory
import time

PROGRAMS = Path(sys.argv[2])
from test_protocol import *  # noqa: E402, F403

SETUP = '''
CREATE SCHEMA "Другая";
CREATE TYPE mood AS ENUM ('sad', 'happy', 'it''s');
CREATE DOMAIN email AS text CHECK (VALUE LIKE '%@%');
CREATE TABLE people (
  id serial PRIMARY KEY, name varchar(200) NOT NULL, age int, rating numeric(6,2), mood mood, mail email, data jsonb, photo bytea,
  tags text[], active bool DEFAULT true, seen timestamptz, born date, number bigint GENERATED ALWAYS AS IDENTITY,
  upper text GENERATED ALWAYS AS (upper(name)) STORED);
CREATE TABLE "Другая"."Заказы ""x""" (org int, "№" int, person int REFERENCES people(id), created_at timestamp, total float8, PRIMARY KEY (org, "№"));
CREATE TABLE lines (id uuid PRIMARY KEY DEFAULT gen_random_uuid(), org int, number int, FOREIGN KEY (org, number) REFERENCES "Другая"."Заказы ""x"""(org, "№"));
CREATE TABLE loose (code text UNIQUE, body text);
CREATE VIEW adults AS SELECT id, name FROM people WHERE age >= 18;
INSERT INTO people (name, age, rating, mood, mail, data, photo, tags, seen, born)
  VALUES ('Анна', 31, 4.50, 'happy', 'a@example.org', '{"a": [1, null]}', '\\x00ff', '{x,"y z"}', '2026-01-02 03:04:05+00', '1995-05-06'),
         ('O''Neil', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL);
INSERT INTO people (name, age) SELECT 'Person ' || n, n FROM generate_series(3, 60) n;
INSERT INTO "Другая"."Заказы ""x""" VALUES (1, 1, 1, '2026-01-01', 0.1), (1, 2, 1, '2026-02-01', 2), (2, 1, NULL, '2026-03-01', 3);
INSERT INTO lines (org, number) VALUES (1, 2);
INSERT INTO loose VALUES (NULL, 'a'), ('k', 'b');
'''
QUERY = 'SELECT p.name, p.id, o."№", o.org, count(*) OVER () AS n FROM people p LEFT JOIN "Другая"."Заказы ""x""" o ON o.person = p.id WHERE p.id < 3 ORDER BY p.id, o."№"'


@contextmanager  # noqa: F405
def postgres():
    with TemporaryDirectory(prefix="tezbar-pg-") as folder:
        folder = Path(folder)
        (folder / "password").write_text(PASSWORD, encoding="utf-8")
        plain = {"PATH": "/usr/bin:/bin", "LC_ALL": "C", "TZ": "UTC", "PGPASSWORD": PASSWORD, "HOME": str(folder)}
        subprocess.run([PROGRAMS / "initdb", "-D", folder / "data", "-U", "tester", "--pwfile", folder / "password", "--auth=scram-sha-256", "-E", "UTF8", "--locale=C",
                        "--locale-provider=builtin", "--builtin-locale=C.UTF-8"],
                       check=True, env=plain, stdout=subprocess.DEVNULL)
        with socket.socket() as free:
            free.bind(("127.0.0.1", 0))
            port = free.getsockname()[1]
        log = (folder / "log").open("w")
        running = subprocess.Popen([PROGRAMS / "postgres", "-D", folder / "data", "-p", str(port), "-c", "listen_addresses=127.0.0.1", "-c", "unix_socket_directories="],
                                   env=plain, stdout=log, stderr=log)

        def ask(sql):
            done = subprocess.run([PROGRAMS / "psql", "-X", "-q", "-A", "-t", "-v", "ON_ERROR_STOP=1", "-h", "127.0.0.1", "-p", str(port), "-U", "tester", "-d", "postgres"],
                                  input=sql, env=plain, capture_output=True, text=True, encoding="utf-8")
            assert not done.returncode, done.stderr
            return done.stdout.strip()
        try:
            for _ in range(100):
                if not subprocess.run([PROGRAMS / "pg_isready", "-q", "-h", "127.0.0.1", "-p", str(port)], env=plain).returncode:
                    break
                time.sleep(0.1)
            ask(SETUP)
            yield port, ask
        finally:
            running.terminate()
            running.wait(30)
            log.close()


def everything(data, port_number, ask):
    url = f"postgresql://tester:{quote(PASSWORD, safe='')}@127.0.0.1:{port_number}/postgres"
    made = [QUERY]
    site = Site({API + "checkLicense": {"hasLicense": True}, API + "generateSqlQuery": lambda *_: stream(made[0]),
                 API + "generateFilterFromText": {"sqlClause": "WHERE age > 58"}})
    with drive(data, "spiceblow-database", site, [PASSWORD, url], HOST) as port:
        session, view = port.open("search-database")
        for bad, words in [(url.replace("s3cret", "other"), "refused the sign-in"), (url + "?sslmode=require", "encrypted connection"), (url.replace("/postgres", "/none"), "no database with this name")]:
            view = wrong(port, session, view, "Add Database", words, name="X", url_secret=bad)
        view = press(port, session, view, "Add Database", name="Real", url_secret=url)
        assert set(titles(view)[2:]) == {"people", "lines", "loose", "adults", 'Заказы "x"'}, titles(view)

        view = press(port, session, view, "View Rows", "people")
        first = beside(view, "1")
        print("a row:", first)
        assert first["rating"] == "4.50" and first["data"] == '{"a": [1, null]}' and first["photo"] == "\\x00ff" and first["active"] == "true" and first["number"] == "1"
        assert len(titles(more(port, session))) == 40
        view = choose(port, session, port.search(session, ""), "all")
        for typed, found in [("анн", ["1"]), ("31", ["1", "31"]), ("4.5", ["1"]), ("1995-05", ["1"]), ("HAPP", ["1"]), ("example.org", ["1"]), ("50%", []), ("' OR 1=1 --", [])]:
            view = port.search(session, typed)
            assert set(found) <= set(titles(view)) and (found or not titles(view)), (typed, titles(view), says(view))
        view = port.search(session, "")
        view = press(port, session, view, "Count Rows", "1")
        assert "Row Count: 60" in notice(view)
        press(port, session, view, "Export as CSV File", "1")
        text = Path(calls(port, "host.clipboard.writeFiles")[-1]["paths"][0]).read_text(encoding="utf-8")
        assert len(text.splitlines()) == 61 and '"{""a"": [1, null]}"' in text

        # Every kind of value can be written, and stays outside of the statement.
        view = port.search(session, "")
        form = press(port, session, view, "Update Row", "2")
        names = {props["title"]: key for key, props in fields(form).items()}
        assert "upper" not in names and "number" not in names, "What the database calculates cannot be edited"
        typed = {"name": "Б'; DROP TABLE people; --", "age": "7", "rating": "1.25", "mood": "it's", "mail": "b@example.org", "data": '{"b": "Ж"}', "photo": "\\x01", "tags": '{"q r",s}',
                 "active": "false", "seen": "2026-05-06 07:08:09+00", "born": "2001-02-03"}
        preview = press(port, session, form, "Update Row", **filled(form, **{names[name]: value for name, value in typed.items()}))
        view = press(port, session, preview, "Execute Query")
        assert "Changes Made" in notice(view), notice(view)
        assert ask("SELECT name, age, rating, mood, mail, data, photo, tags, active, born, upper IS NOT NULL FROM people WHERE id = 2") \
            == "Б'; DROP TABLE people; --|7|1.25|it's|b@example.org|{\"b\": \"Ж\"}|\\x01|{\"q r\",s}|f|2001-02-03|t"
        for change, words in [({"age": "сорок"}, "invalid input syntax"), ({"mail": "nobody"}, "violates check constraint")]:
            form = press(port, session, view, "Update Row", "2")
            preview = press(port, session, form, "Update Row", **filled(form, **{names[name]: value for name, value in change.items()}))
            preview = wrong(port, session, preview, "Execute Query", words)
            view = back(port, session, preview)
        # A row that others refer to is not deleted, and the server says why.
        preview = wrong(port, session, press(port, session, view, "Delete Row", "1"), "Delete", "violates foreign key")
        view = back(port, session, preview)
        preview = press(port, session, view, "Delete Row", "3")
        ask("UPDATE people SET age = 1 WHERE id = 3")
        preview = wrong(port, session, preview, "Delete", "changed since it was shown")
        view = back(port, session, preview)
        view = press(port, session, press(port, session, view, "Delete Row", "4"), "Delete")
        assert ask("SELECT count(*) FROM people") == "59" and "Changes Made" in notice(view)
        form = press(port, session, view, "Insert New Row", "1")
        view = press(port, session, press(port, session, form, "Insert Row", **filled(form, **{names["name"]: "Новый"})), "Execute Query")
        assert ask("SELECT id, name, age, active FROM people ORDER BY id DESC LIMIT 1") == "61|Новый||t"
        form = press(port, session, view, "Duplicate Row", "1")
        view = press(port, session, press(port, session, form, "Duplicate Row", **filled(form)), "Execute Query")
        assert ask("SELECT id, name, rating, photo, tags FROM people ORDER BY id DESC LIMIT 1") == "62|Анна|4.50|\\x00ff|{x,\"y z\"}"

        # A search in plain words, and links over a key of two columns, in both directions.
        view = choose(port, session, view, "natural")
        view = port.search(session, "старше 58")
        assert titles(view) == ["59", "60"], (titles(view), says(view))
        view = port.search(session, "")
        linked = press(port, session, view, "Open “Заказы \"x\"”", "1")
        assert titles(linked) == ["1, 2", "1, 1"], titles(linked)
        lines = press(port, session, linked, "Open “lines”", "1, 2")
        assert len(titles(lines)) == 1
        up = press(port, session, lines, "Open “Заказы \"x\"”", titles(lines)[0])
        assert titles(up) == ["1, 2"]
        view = up
        for _ in range(4):
            view = back(port, session, view)
        for name, words in [("adults", "no primary key"), ("loose", "no primary key")]:
            view = press(port, session, view, "View Rows", name)
            assert titles(view)
            view = back(port, session, wrong(port, session, view, "Delete Row", words, titles(view)[0]))

        # A query of the service over two tables, one of which has no row for every person.
        form = press(port, session, view, "Add", "Add New Query")
        done = press(port, session, form, "Generate SQL Query", **filled(form, prompt="x"))
        assert "CREATE TABLE" in site.sent("generateSqlQuery")[0]["schema"] and "FOREIGN KEY" in site.sent("generateSqlQuery")[0]["schema"]
        view = press(port, session, done, "Save Query")
        assert len(titles(view)) == 3, (titles(view), notice(view), says(view))
        print("a joined row:", beside(view, titles(view)[0]))
        lonely = titles(view)[-1]
        assert says(press(port, session, view, "Delete Row", lonely)).count("DELETE FROM") == 1
        # Nothing that changes rows gets through the search or a query, whatever the service sends.
        for bad in ["DELETE FROM people", "SELECT 1; DELETE FROM people", "SELECT 1) AS x; DELETE FROM people; --", "WITH gone AS (DELETE FROM people RETURNING id) SELECT * FROM gone", "SELECT setval('people_id_seq', 1000)"]:
            made[0] = bad
            session, view = port.open("search-database")
            form = press(port, session, view, "Add", "Add New Query")
            wrong(port, session, form, "Generate SQL Query", "No Working Query", **filled(form, prompt="x"))
        assert ask("SELECT count(*) FROM people") == "61" and ask("SELECT last_value < 100 FROM people_id_seq") == "t"
    print("PostgreSQL", ask("SHOW server_version"), "ok")


if __name__ == "__main__":
    with postgres() as (port_number, ask), TemporaryDirectory(prefix="tezbar-real-") as data:
        everything(Path(data), port_number, ask)
