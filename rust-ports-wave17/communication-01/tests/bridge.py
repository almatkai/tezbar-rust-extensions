"""A stand-in for Proton Mail Bridge: IMAP and SMTP on this computer, with invented e-mails.

It knows only what the extension uses. The key below was made for these tests and protects nothing.
"""
import base64
from datetime import datetime, timezone
from email.message import EmailMessage
from email.policy import SMTP
from email.header import decode_header, make_header
import hashlib
import re
import socket
import ssl
from threading import Thread
import time

# The usual frame of a PEM file is added below, so that no scanner takes this for a real key.
KEY = """MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQg8HJ/vX0sH9aAvZrK
cf/lwXL8Jp3iVGNcVr0A3VQuILmhRANCAARDWnBd/2t9feC5OA9qTcsRayJu/YeT
SFNnn76mlrz9B7trH2PkOEJkz0Do1YBvnfv6CrXFp2dgSXC2Aiz8EVjW"""
CERTIFICATE = """MIIBmjCCAUGgAwIBAgIUW05Zx1KMIpdJoMhALlVK+6qfa8IwCgYIKoZIzj0EAwIw
FDESMBAGA1UEAwwJbG9jYWxob3N0MCAXDTI2MTIyNTA0MzQxOVoYDzIxMjYxMjAx
MDQzNDE5WjAUMRIwEAYDVQQDDAlsb2NhbGhvc3QwWTATBgcqhkjOPQIBBggqhkjO
PQMBBwNCAARDWnBd/2t9feC5OA9qTcsRayJu/YeTSFNnn76mlrz9B7trH2PkOEJk
z0Do1YBvnfv6CrXFp2dgSXC2Aiz8EVjWo28wbTAdBgNVHQ4EFgQUf5kDTCjTDeTn
mIjEacwrRoLTBJcwHwYDVR0jBBgwFoAUf5kDTCjTDeTnmIjEacwrRoLTBJcwDwYD
VR0TAQH/BAUwAwEB/zAaBgNVHREEEzARgglsb2NhbGhvc3SHBH8AAAEwCgYIKoZI
zj0EAwIDRwAwRAIgZ7Qi/C/WVBpJ9e2ZnepOjerS/zTFoRYtrSDoEu493WgCICvf
blB6OMDmKVMGMBFr+lHobOONhSnK01KRn/QRqMt1"""
FINGERPRINT = hashlib.sha256(base64.b64decode(CERTIFICATE)).hexdigest()
TEXT = '("TEXT" "PLAIN" ("CHARSET" "utf-8") NIL NIL "8BIT" 10 1)'


def frame(kind, body):
    return f"-----BEGIN {kind}-----\n{body}\n-----END {kind}-----\n"


def letter(subject, sender, text, *, html=None, files=(), to="me@proton.example", **headers):
    """The bytes of an e-mail. `files` are (name, bytes)."""
    message = EmailMessage(policy=SMTP)
    message["Subject"], message["From"], message["To"] = subject, sender, to
    for name, value in headers.items():
        message[name.replace("_", "-")] = value
    message.set_content(text)
    if html:
        message.add_alternative(html, subtype="html")
    for name, content in files:
        message.add_attachment(content, maintype="application", subtype="pdf", filename=name)
    return message.as_bytes()


class Mail:
    def __init__(self, uid, raw, at, read=False):
        self.uid, self.raw, self.at, self.flags = uid, raw, at, {"\\Seen"} if read else set()

    def header(self, name):
        head = re.split(rb"\r\n(?![ \t])", self.raw.split(b"\r\n\r\n")[0])
        found = [line for line in head if line.lower().startswith(name.lower().encode() + b":")]
        return found[0].split(b":", 1)[1].decode() if found else ""

    def matches(self, words):
        said = [str(make_header(decode_header(self.header(name).strip()))) for name in ("Subject", "From")]
        return any(words.lower() in text.lower() for text in said)

    def fields(self, what):
        out = [f"UID {self.uid}".encode()]
        if "FLAGS" in what:
            out.append(f"FLAGS ({' '.join(sorted(self.flags))})".encode())
        if "INTERNALDATE" in what:
            out.append(self.at.astimezone(timezone.utc).strftime('INTERNALDATE "%d-%b-%Y %H:%M:%S +0000"').encode())
        if "BODYSTRUCTURE" in what:
            part = '("APPLICATION" "PDF" NIL NIL NIL "BASE64" 10 NIL ("ATTACHMENT" ("FILENAME" "x.pdf")) NIL)'
            out.append(f"BODYSTRUCTURE {f'({TEXT}{part} MIXED)' if b'attachment;' in self.raw else TEXT}".encode())
        wanted = re.search(r"HEADER\.FIELDS \(([^)]*)\)", what)
        if wanted:
            names = wanted[1].split()
            lines = re.split(rb"\r\n(?![ \t])", self.raw.split(b"\r\n\r\n")[0])
            head = b"".join(line + b"\r\n" for line in lines if line.split(b":")[0].decode().upper() in names) + b"\r\n"
            out.append(f"BODY[HEADER.FIELDS ({wanted[1]})] {{{len(head)}}}\r\n".encode() + head)
        part = re.search(r"BODY\.PEEK\[\]<0\.(\d+)>", what)
        if part:
            body = self.raw[:int(part[1])]
            out.append(f"BODY[]<0> {{{len(body)}}}\r\n".encode() + body)
        return b" ".join(out)


class Folder:
    def __init__(self, flags="", mails=(), version=7):
        self.flags, self.version, self.mails = flags, version, []
        for raw, at, read in mails:
            self.add(raw, at, read)

    def add(self, raw, at=None, read=False):
        mail = Mail(max([mail.uid for mail in self.mails], default=0) + 1, raw, at or datetime.now(timezone.utc), read)
        self.mails.append(mail)
        return mail

    def within(self, numbers):
        chosen = set()
        for part in numbers.split(","):
            first, _, last = part.partition(":")
            chosen |= set(range(int(first), int(last or first) + 1))
        return [mail for mail in self.mails if mail.uid in chosen]


class Talk:
    """Lines of one connection."""

    def __init__(self, conn):
        self.conn, self.rest = conn, b""

    def send(self, text):
        self.conn.sendall(text if isinstance(text, bytes) else text.encode())

    def more(self):
        data = self.conn.recv(65536)
        if not data:
            raise EOFError
        self.rest += data

    def line(self):
        while b"\r\n" not in self.rest:
            self.more()
        line, self.rest = self.rest.split(b"\r\n", 1)
        return line.decode()

    def exact(self, count):
        while len(self.rest) < count:
            self.more()
        data, self.rest = self.rest[:count], self.rest[count:]
        return data.decode()

    def command(self):
        """The words of an IMAP command with its literals, and the whole text."""
        words, whole = [], ""
        while True:
            line = self.line()
            more = re.search(r"\{(\d+)\}$", line)
            text = line[:more.start()] if more else line
            whole += text
            for quoted, word in re.findall(r'"([^"]*)"|([^\s"]+)', text):
                words.append(quoted or word)
            if not more:
                return words, whole
            self.send("+ go on\r\n")
            words.append(self.exact(int(more[1])))


class Bridge:
    """`mode` is starttls, tls (from the start), plain (without encryption) or closed."""

    def __init__(self, data, password, folders, mode="starttls"):
        self.password, self.folders, self.mode = password, folders, mode
        self.user = "me@proton.example"
        self.abilities = "IMAP4rev1 MOVE UIDPLUS"
        self.ways = "PLAIN LOGIN"
        # Commands that end the connection, commands that are refused, and recipients nobody knows.
        self.drops, self.refusals, self.unknown = set(), {}, set()
        # What follows a message that was handed over: accept, refuse or drop.
        self.ending = "accept"
        self.log, self.sent, self.logins = [], [], 0
        # Seconds before the greeting.
        self.late = 0
        data.mkdir(parents=True, exist_ok=True)
        pem = data / "test-server.pem"
        pem.write_text(frame("PRIVATE KEY", KEY) + frame("CERTIFICATE", CERTIFICATE))
        self.tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        self.tls.load_cert_chain(pem)

    def __enter__(self):
        self.doors = [socket.create_server(("127.0.0.1", 0)) for _ in range(2)]
        self.imap, self.smtp = (str(door.getsockname()[1]) for door in self.doors)
        for door, talk in zip(self.doors, (self._imap, self._smtp)):
            Thread(target=self._listen, args=(door, talk), daemon=True).start()
        return self

    def __exit__(self, *_):
        for door in self.doors:
            door.close()

    def _listen(self, door, talk):
        while True:
            try:
                conn, _ = door.accept()
            except OSError:
                return
            Thread(target=self._serve, args=(conn, talk), daemon=True).start()

    def _serve(self, conn, talk):
        io = Talk(conn)
        try:
            if self.mode == "tls":
                io.conn = self.tls.wrap_socket(conn, server_side=True)
            time.sleep(self.late)
            if self.mode != "closed":
                talk(io)
        except (OSError, EOFError):
            pass  # The other side left, which is its right.
        finally:
            io.conn.close()

    def said(self, start):
        return [line for line in self.log if line.startswith(start)]

    def _imap(self, io):
        secure, signed_in, here = self.mode == "tls", False, None
        io.send("* OK Bridge ready\r\n")
        while True:
            words, whole = io.command()
            tag, name = words[0], words[1].upper()
            rest = words[2:]
            if name == "UID":
                name, rest = f"UID {words[2].upper()}", words[3:]
            self.log.append(name if name == "LOGIN" else whole.split(" ", 1)[1])
            if name in self.drops:
                return
            done = f"{tag} OK done\r\n"
            if name in self.refusals:
                io.send(f"{tag} NO {self.refusals[name]}\r\n")
            elif name == "STARTTLS" and self.mode == "starttls" and not secure:
                io.send(done)
                io.conn, secure = self.tls.wrap_socket(io.conn, server_side=True), True
            elif name == "LOGIN":
                signed_in = rest == [self.user, self.password]
                self.logins += signed_in
                io.send(done if signed_in else f"{tag} NO wrong password {rest[1]}\r\n")
            elif not signed_in:
                io.send(f"{tag} BAD sign in first\r\n")
            elif name == "NOOP":
                io.send(done)
            elif name == "CAPABILITY":
                io.send(f"* CAPABILITY {self.abilities}\r\n{done}")
            elif name == "LIST":
                io.send("".join(f'* LIST ({folder.flags}) "/" "{path}"\r\n' for path, folder in self.folders.items()) + done)
            elif name == "STATUS":
                mails = self.folders[rest[0]].mails
                unread = sum("\\Seen" not in mail.flags for mail in mails)
                io.send(f'* STATUS "{rest[0]}" (MESSAGES {len(mails)} UNSEEN {unread})\r\n{done}')
            elif name == "SELECT":
                here = self.folders.get(rest[0])
                version = f"* {len(here.mails)} EXISTS\r\n* OK [UIDVALIDITY {here.version}] ok\r\n" if here else ""
                io.send(version + (done if here else f"{tag} NO no such folder\r\n"))
            elif name == "UID SEARCH":
                rest = rest[2:] if rest[0] == "CHARSET" else rest
                found = [mail for mail in here.mails if rest[0] == "ALL" or (rest[0] == "SEEN") == ("\\Seen" in mail.flags)]
                if len(rest) > 1:
                    assert rest[1:3] == ["OR", "SUBJECT"] and rest[4] == "FROM" and rest[3] == rest[5], rest
                    found = [mail for mail in found if mail.matches(rest[3])]
                io.send(f"* SEARCH {' '.join(str(mail.uid) for mail in found)}\r\n{done}")
            elif name == "UID FETCH":
                for place, mail in enumerate(here.within(rest[0])):
                    io.send(f"* {place + 1} FETCH (".encode() + mail.fields(whole) + b")\r\n")
                io.send(done)
            elif name == "UID STORE":
                flag = re.search(r"\((.*)\)", whole)[1]
                for mail in here.within(rest[0]):
                    mail.flags = mail.flags | {flag} if rest[1].startswith("+") else mail.flags - {flag}
                io.send(done)
            elif name in ("UID MOVE", "UID COPY"):
                for mail in here.within(rest[0]):
                    self.folders[rest[1]].add(mail.raw, mail.at, "\\Seen" in mail.flags)
                    if name == "UID MOVE":
                        here.mails.remove(mail)
                io.send(done)
            elif name == "UID EXPUNGE":
                here.mails = [mail for mail in here.mails if mail not in here.within(rest[0]) or "\\Deleted" not in mail.flags]
                io.send(done)
            else:
                io.send(f"{tag} BAD unknown command\r\n")

    def _smtp(self, io):
        secure, signed_in, mail = self.mode == "tls", False, {"to": []}
        good = "\0".join(["", self.user, self.password])
        io.send("220 Bridge ready\r\n")
        while True:
            line = io.line()
            name = line.split(" ")[0].upper()
            self.log.append("AUTH" if name == "AUTH" else line)
            if name in self.drops:
                return
            if name == "EHLO":
                offers = ["localhost", *(["STARTTLS"] if self.mode == "starttls" and not secure else []), f"AUTH {self.ways}"]
                io.send("".join(f"250{' ' if offer is offers[-1] else '-'}{offer}\r\n" for offer in offers))
            elif name == "STARTTLS":
                io.send("220 go on\r\n")
                io.conn, secure = self.tls.wrap_socket(io.conn, server_side=True), True
            elif name == "AUTH":
                if line == "AUTH LOGIN":
                    given = ""
                    for question in ("VXNlcm5hbWU6", "UGFzc3dvcmQ6"):
                        io.send(f"334 {question}\r\n")
                        given += "\0" + base64.b64decode(io.line()).decode()
                else:
                    given = base64.b64decode(line.split(" ")[2]).decode()
                signed_in = given == good
                io.send("235 welcome\r\n" if signed_in else "535 wrong\r\n")
            elif name == "QUIT":
                io.send("221 bye\r\n")
                return
            elif not signed_in:
                io.send("530 sign in first\r\n")
            elif name == "RCPT":
                address = re.search("<(.*)>", line)[1]
                mail["to"].append(address)
                io.send(f"550 nobody is called {address}\r\n" if address in self.unknown else "250 ok\r\n")
            elif name == "DATA":
                io.send("354 go on\r\n")
                lines = []
                while (line := io.line()) != ".":
                    lines.append(line)
                if self.ending == "drop":
                    return
                if self.ending == "accept":
                    self.sent.append({**mail, "raw": "\r\n".join(lines).encode()})
                io.send("250 ok\r\n" if self.ending == "accept" else "554 the content was refused\r\n")
            else:
                io.send("250 ok\r\n")
