"""Stand-ins for a PostgreSQL and a MySQL server, on localhost only and with invented data.

They speak as much of the two protocols as the drivers need. SQLite runs the statements about rows,
so conditions, transactions and constraints are real; what a server says about its own tables comes
from the descriptions below. SQLite is laxer than both servers: a statement that works here is not
proof that it works there.
"""
import hashlib
import os
import re
import socket
import socketserver
import sqlite3
import struct
import sys
import threading

# Name: PostgreSQL number, PostgreSQL word, MySQL column type, MySQL data type, SQLite type.
KINDS = {
    "int": (23, "integer", "int", "int", "INTEGER"),
    "text": (25, "text", "varchar(255)", "varchar", "TEXT"),
    "time": (1114, "timestamp without time zone", "datetime", "datetime", "TEXT"),
    "json": (3802, "jsonb", "json", "json", "TEXT"),
    "mood": (90001, "mood", "enum('sad','happy')", "enum", "TEXT"),
}
MOODS = '["sad","happy"]'


class Column:
    def __init__(self, name, kind, null=True, default=None):
        self.name, self.kind, self.null, self.default = name, kind, null, default


class Refused(Exception):
    """An error that the server reports: (SQLSTATE or MySQL number, message)."""


class Gone(Exception):
    """The server breaks the connection."""


# Table: columns, the columns of the primary key, and a unique column that may be empty.
TABLES = {
    "people": ([Column("id", "int", False, "next"), Column("name", "text", False), Column("age", "int"), Column("mood", "mood"), Column("note", "text")], ["id"], None),
    "orders": ([Column("id", "int", False, "next"), Column("customer", "int"), Column("total", "int"), Column("created_at", "time")], ["id"], None),
    "log": ([Column("body", "text"), Column("code", "text")], [], "code"),
}
# Name, table, column, other table, other column.
LINKS = [("orders_customer", "orders", "customer", "people", "id")]


def exactly(peer, size):
    data = b""
    while len(data) < size:
        part = peer.recv(size - len(data))
        if not part:
            raise Gone
        data += part
    return data


def translate(sql):
    """A statement for PostgreSQL or MySQL as SQLite reads it, and where values are cut."""
    sql, limits = sql.removesuffix(" FOR UPDATE"), None
    page = re.fullmatch(r"SELECT (.*?) FROM \(\n(.*)\n\) AS page\(.*\)", sql, re.S)
    if page:
        limits = [int(m[2]) if m[1] else None for m in re.finditer(r"(left\()?\bc\d+::text(?:, (\d+)\))?", page[1])]
        sql = page[2]
    sql = sql.replace("count(*)::text", "count(*)")
    sql = re.sub(r'(\$\d+|"[^"]+")::(text|numeric)', lambda m: f"CAST({m[1]} AS {m[2]})", sql)
    sql = re.sub(r"\bI?LIKE (\$\d+|\?)", lambda m: f"LIKE {m[1]} ESCAPE '{chr(92)}'", sql)
    return re.sub(r"\$(\d+)", r"?\1", sql), limits


class Database:
    """`queries` says for the text of a query what its columns are: (name, table, column, kind)."""

    def __init__(self, folder, kind, password):
        self.postgres, self.password = kind == "postgres", password
        self.schema = "public" if self.postgres else "shop"
        folder.mkdir(parents=True, exist_ok=True)
        self.file = folder / f"{kind}.db"
        self.queries, self.log, self.trouble, self.down = {}, [], None, False
        self.live, self.count, self.lock = set(), 0, threading.Lock()
        for name, (columns, key, _) in TABLES.items():
            parts = [f'"{c.name}" {KINDS[c.kind][4]}{" PRIMARY KEY" if key == [c.name] else ""}{"" if c.null or key == [c.name] else " NOT NULL"}' for c in columns]
            self.run(f'CREATE TABLE S."{name}" ({", ".join(parts)})')
        database = self

        class Handler(socketserver.BaseRequestHandler):
            def handle(self):
                database.serve(self.request)

        class Server(socketserver.ThreadingTCPServer):
            daemon_threads, block_on_close = True, False

            def handle_error(self, request, client_address):
                if not isinstance(sys.exc_info()[1], (OSError, Gone, struct.error)):
                    super().handle_error(request, client_address)

        self.server = Server(("127.0.0.1", 0), Handler)
        self.port = self.server.server_address[1]
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def close(self):
        self.drop()
        self.server.shutdown()
        self.server.server_close()

    def drop(self):
        """Breaks every open connection."""
        with self.lock:
            for one in self.live:
                try:
                    one.shutdown(socket.SHUT_RDWR)
                except OSError:
                    pass

    def connect(self):
        lite = sqlite3.connect(":memory:", isolation_level=None, timeout=5)
        lite.execute(f"ATTACH DATABASE ? AS \"{self.schema}\"", (str(self.file),))
        return lite

    def run(self, sql, *values):
        """What a test does behind the back of the extension. `S` stands for the schema."""
        lite = self.connect()
        try:
            return lite.execute(re.sub(r"\bS\.", f'"{self.schema}".', sql), values).fetchall()
        finally:
            lite.close()

    def fill(self, table, rows):
        lite = self.connect()
        lite.execute("BEGIN")
        lite.executemany(f'INSERT INTO "{self.schema}"."{table}" VALUES ({", ".join("?" * len(rows[0]))})', rows)
        lite.execute("COMMIT")
        lite.close()

    # --- What was asked -----------------------------------------------------------------------

    def asked(self, part):
        """The statements that contain a text: (connection, statement, values)."""
        return [one for one in self.log if part in one[1]]

    def writes(self):
        """The statements that change rows."""
        return [one for one in self.log if re.match(r"(INSERT|UPDATE|DELETE)\b", one[1])]

    def commits(self):
        return len(self.asked("COMMIT"))

    # --- Answers ------------------------------------------------------------------------------

    def note(self, number, sql, values=()):
        self.log.append((number, sql, list(values)))
        trouble = self.trouble and self.trouble(sql)
        if trouble == "close":
            raise Gone
        if trouble:
            raise Refused(*trouble)

    def command(self, lite, number, sql):
        """A statement without a result."""
        self.note(number, sql)
        if sql == "START TRANSACTION READ ONLY":
            lite.execute("BEGIN")
            lite.execute("PRAGMA query_only = ON")
        elif sql.startswith("START TRANSACTION"):
            lite.execute("BEGIN IMMEDIATE")
        elif sql in ("COMMIT", "ROLLBACK"):
            if lite.in_transaction:
                lite.execute(sql)
            lite.execute("PRAGMA query_only = OFF")
        elif not sql.startswith("SET "):
            raise Refused("42601", f"unexpected {sql[:60]}")

    def answer(self, lite, number, sql, values):
        """(names, rows), or (None, number of changed rows)."""
        self.note(number, sql, values)
        if not lite.in_transaction:
            raise Refused("25000", "a statement outside of a transaction")
        if "information_schema" in sql or "pg_catalog" in sql:
            rows = self.catalog(sql, values)
            return [f"x{n}" for n in range(len(rows[0]) if rows else 1)], rows
        text, limits = translate(sql)
        try:
            cursor = lite.execute(text, values)
            if cursor.description is None:
                return None, cursor.rowcount
            rows = cursor.fetchall()
        except sqlite3.Error as error:
            raise Refused("42601", str(error)) from None
        if limits:
            rows = [[value if limit is None or value is None else str(value)[:limit] for value, limit in zip(row, limits)] for row in rows]
        return [column[0] for column in cursor.description], rows

    @staticmethod
    def check(lite, sql, count):
        """Compiles a statement without running it."""
        try:
            lite.execute("EXPLAIN " + translate(sql)[0], [None] * count)
        except sqlite3.Error as error:
            raise Refused("42601", str(error)) from None

    def columns(self, lite, number, sql):
        """The columns of a query that is only prepared: (name, table, column, kind)."""
        self.note(number, sql)
        self.check(lite, sql, 0)
        inner = re.fullmatch(r"SELECT \* FROM \(\n(.*)\n\) AS subquery", sql, re.S)
        inner = inner[1] if inner else sql
        if inner not in self.queries:
            raise Refused("42601", "the test does not describe this query")
        return self.queries[inner]

    def catalog(self, sql, values):
        pg, schema = self.postgres, self.schema
        if "LIMIT 5000" in sql:
            return [(schema, name, " ".join(c.name for c in columns) if pg else "") for name, (columns, *_) in TABLES.items()]
        if "engines" in sql:
            return [("YES",)]
        if "::oid[]" in sql:
            wanted = values[0].strip("{}").split(",")
            return [(str(16384 + n), str(at), schema, name, column.name)
                    for n, (name, (columns, *_)) in enumerate(TABLES.items()) if str(16384 + n) in wanted
                    for at, column in enumerate(columns, 1)]
        if values[0] != schema:
            return []
        if "character_maximum_length" in sql:
            return [(schema, name, c.name, KINDS[c.kind][1 if pg else 3], None, "YES" if c.null else "NO", None) for name, (columns, *_) in sorted(TABLES.items()) for c in columns]
        if "side.inbound" in sql or "UNION ALL" in sql:
            own = [("false" if pg else 0, str(n), name, schema, other, column, theirs, 1) for n, (name, table, column, other, theirs) in enumerate(LINKS) if table == values[1]]
            back = [("true" if pg else 1, str(n), name, schema, table, theirs, column, 1) for n, (name, table, column, other, theirs) in enumerate(LINKS) if other == values[1]]
            return [row[:7] if pg else row for row in own + back]
        if "contype" in sql or "referenced_table_name IS NOT NULL" in sql:
            return [(schema, table, column, schema, other, theirs) for _, table, column, other, theirs in LINKS]
        columns, key, unique = TABLES.get(values[1], ([], [], None))
        if "indisunique" in sql or ".statistics" in sql:
            yes, no = ("true", "false") if pg else (1, 0)
            return [("500" if pg else "PRIMARY", yes, name, yes) for name in key] + ([("501", no, unique, no)] if unique else [])
        if pg:
            return [(c.name, KINDS[c.kind][1], str(KINDS[c.kind][0]), "false" if c.null else "true", "nextval('ids')" if c.default else None, "", MOODS if c.kind == "mood" else None) for c in columns]
        return [(c.name, KINDS[c.kind][2], KINDS[c.kind][3], "YES" if c.null else "NO", None, "auto_increment" if c.default else "", "") for c in columns]

    # --- Connections --------------------------------------------------------------------------

    def serve(self, peer):
        if self.down:
            return
        with self.lock:
            self.live.add(peer)
            self.count += 1
            number = self.count
        lite = self.connect()
        try:
            (self.speak_postgres if self.postgres else self.speak_mysql)(peer, lite, number)
        except (Gone, OSError):
            pass
        finally:
            lite.close()
            with self.lock:
                self.live.discard(peer)

    def speak_postgres(self, peer, lite, number):
        def read(size):
            return exactly(peer, size)

        def send(*messages):
            peer.sendall(b"".join(kind + struct.pack("!i", len(body) + 4) + body for kind, body in messages))

        def failure(error):
            code, message = error.args
            return b"E", b"SERROR\0VERROR\0C" + str(code).encode() + b"\0M" + message.encode() + b"\0\0"

        def described(columns):
            body = struct.pack("!h", len(columns))
            for name, table, at, kind in columns:
                body += name.encode() + b"\0" + struct.pack("!ihihih", table, at, kind, -1, -1, 0)
            return b"T", body

        ready = b"Z", b"T" if lite.in_transaction else b"I"
        while True:
            start = read(struct.unpack("!i", read(4))[0] - 4)
            if struct.unpack("!i", start[:4])[0] != 80877103:
                break
            peer.sendall(b"N")  # no encryption here
        send((b"R", struct.pack("!i", 3)))
        read(1)
        if read(struct.unpack("!i", read(4))[0] - 4)[:-1].decode() != self.password:
            send(failure(Refused("28P01", f"password authentication failed, not {self.password}")))
            return
        send((b"R", struct.pack("!i", 0)), (b"S", b"client_encoding\0UTF8\0"), ready)
        texts, sql, values, result, skipping = {}, "", [], None, False
        while True:
            kind = read(1)
            body = read(struct.unpack("!i", read(4))[0] - 4)
            if kind == b"X":
                return
            if kind == b"S":
                skipping = False
                send(ready)
                continue
            if skipping:
                continue
            try:
                if kind == b"Q":
                    try:
                        for part in body[:-1].decode().split("; "):
                            self.command(lite, number, part)
                            send((b"C", b"OK\0"))
                    except Refused as error:
                        send(failure(error))
                    send(ready)
                elif kind == b"P":
                    name, sql = body.split(b"\0")[:2]
                    texts[name] = sql = sql.decode()
                    send((b"1", b""))
                elif kind == b"B":
                    values = self.bound(body)
                    send((b"2", b""))
                elif kind == b"D":
                    name = body[1:-1]
                    send((b"t", b"\0\0"))
                    if name:
                        order = list(TABLES)
                        found = [(title, 16384 + order.index(table) if table else 0, [c.name for c in TABLES[table][0]].index(column) + 1 if table else 0, KINDS[sort][0])
                                 for title, table, column, sort in self.columns(lite, number, texts[name])]
                        send(described(found) if found else (b"n", b""))
                    else:
                        names, result = self.answer(lite, number, texts[name], values)
                        send((b"n", b"") if names is None else described([(one, 0, 0, 25) for one in names]))
                elif kind == b"E":
                    if isinstance(result, int):
                        word = sql.split()[0]
                        send((b"C", f"{word}{' 0' if word == 'INSERT' else ''} {result}\0".encode()))
                        continue
                    rows = []
                    for row in result:
                        cells = [None if cell is None else str(cell).encode() for cell in row]
                        rows.append((b"D", struct.pack("!h", len(cells)) + b"".join(struct.pack("!i", -1) if cell is None else struct.pack("!i", len(cell)) + cell for cell in cells)))
                    send(*rows, (b"C", f"SELECT {len(rows)}\0".encode()))
                elif kind == b"C":
                    send((b"3", b""))
            except Refused as error:
                skipping = True
                send(failure(error))

    @staticmethod
    def bound(body):
        at = body.index(b"\0", body.index(b"\0") + 1) + 1
        formats = struct.unpack_from("!h", body, at)[0]
        assert set(struct.unpack_from(f"!{formats}h", body, at + 2)) <= {0}, "values have to travel as text"
        at += 2 + 2 * formats
        count, values = struct.unpack_from("!h", body, at)[0], []
        at += 2
        for _ in range(count):
            size = struct.unpack_from("!i", body, at)[0]
            at += 4
            values.append(None if size < 0 else body[at:at + size].decode())
            at += max(size, 0)
        return values

    def speak_mysql(self, peer, lite, number):
        turn = 0

        def read():
            nonlocal turn
            head = exactly(peer, 4)
            turn = head[3]
            return exactly(peer, int.from_bytes(head[:3], "little"))

        def send(*bodies):
            nonlocal turn
            out = b""
            for body in bodies:
                out += len(body).to_bytes(3, "little") + bytes([turn]) + body
                turn = (turn + 1) % 256
            peer.sendall(out)

        def size_of(count):
            return bytes([count]) if count < 251 else b"\xfc" + struct.pack("<H", count) if count < 65536 else b"\xfd" + count.to_bytes(3, "little")

        def word(text):
            raw = text if isinstance(text, bytes) else str(text).encode()
            return size_of(len(raw)) + raw

        def done(count=0):
            return b"\0" + size_of(count) + b"\0" + struct.pack("<HH", 2, 0)

        def failure(error):
            code, message = error.args
            return b"\xff" + struct.pack("<H", code if isinstance(code, int) else 1064) + b"#42000" + message.encode()

        def described(name, table, column, number_like):
            schema = self.schema if table else ""
            return b"".join(map(word, ["def", schema, table or "", table or "", name, column or ""])) + b"\x0c" + struct.pack("<HIBHB", 63 if number_like else 255, 1020, 8 if number_like else 253, 0, 0) + b"\0\0"

        end = b"\xfe" + struct.pack("<HH", 0, 2)
        salt = bytes(33 + byte % 90 for byte in os.urandom(20))
        able = 0x1 | 0x2 | 0x8 | 0x200 | 0x2000 | 0x8000 | 0x80000
        send(b"\x0a8.4.0\0" + struct.pack("<I", number) + salt[:8] + b"\0" + struct.pack("<HBHH", able & 0xffff, 255, 2, able >> 16) + b"\x15" + bytes(10) + salt[8:] + b"\0mysql_native_password\0")
        hello = read()
        turn += 1
        at = hello.index(b"\0", 32) + 1
        proof = hello[at + 1:at + 1 + hello[at]]
        inner = hashlib.sha1(self.password.encode()).digest()
        mask = hashlib.sha1(salt + hashlib.sha1(inner).digest()).digest()
        if proof != bytes(a ^ b for a, b in zip(inner, mask)):
            send(failure(Refused(1045, f"Access denied, not {self.password}")))
            return
        send(done())
        texts, made = {}, 0
        while True:
            body = read()
            turn += 1
            kind, body = body[0], body[1:]
            if kind == 1:
                return
            try:
                if kind == 3:
                    self.command(lite, number, body.decode())
                    send(done())
                elif kind == 14:
                    send(done())
                elif kind == 0x16:
                    sql = body.decode()
                    count, made = sql.count("?"), made + 1
                    if "information_schema" not in sql:
                        self.check(lite, sql, count)
                    # Only the query of a user is asked for its columns before it runs.
                    columns, texts[made] = self.queries.get(sql, []), sql
                    send(b"\0" + struct.pack("<IHHBH", made, len(columns), count, 0, 0),
                         *([described("?", None, None, False)] * count + [end] if count else []),
                         *([described(name, table, column, sort == "int") for name, table, column, sort in columns] + [end] if columns else []))
                elif kind == 0x17:
                    sql = texts[struct.unpack_from("<I", body)[0]]
                    names, rows = self.answer(lite, number, sql, self.values(body[9:], sql.count("?")))
                    if names is None:
                        send(done(rows))
                        continue
                    whole = [any(row[n] is not None for row in rows) and all(row[n] is None or isinstance(row[n], int) for row in rows) for n in range(len(names))]
                    lines = []
                    for row in rows:
                        empty = sum(1 << n + 2 for n, cell in enumerate(row) if cell is None)
                        cells = b"".join(b"" if cell is None else struct.pack("<q", cell) if number_like else word(cell) for cell, number_like in zip(row, whole))
                        lines.append(b"\0" + empty.to_bytes((len(row) + 9) // 8, "little") + cells)
                    send(size_of(len(names)), *(described(name, None, None, number_like) for name, number_like in zip(names, whole)), end, *lines, end)
                elif kind == 0x19:
                    del texts[struct.unpack_from("<I", body)[0]]
                else:
                    send(failure(Refused(1047, f"unknown command {kind}")))
            except Refused as error:
                send(failure(error))

    @staticmethod
    def values(body, count):
        if not count:
            return []
        empty = int.from_bytes(body[:(count + 7) // 8], "little")
        at = (count + 7) // 8
        assert body[at] == 1
        types, at, values = body[at + 1:at + 1 + 2 * count], at + 1 + 2 * count, []
        for n in range(count):
            kind = types[2 * n]
            if empty >> n & 1 or kind == 6:
                values.append(None)
            elif kind == 8:
                values.append(struct.unpack_from("<Q" if types[2 * n + 1] & 0x80 else "<q", body, at)[0])
                at += 8
            else:
                size, at = body[at], at + 1
                if size >= 251:
                    wide = {0xfc: 2, 0xfd: 3, 0xfe: 8}[size]
                    size, at = int.from_bytes(body[at:at + wide], "little"), at + wide
                values.append(body[at:at + size].decode())
                at += size
        return values
