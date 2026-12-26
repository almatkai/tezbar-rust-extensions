"""Protocol tests for the developer-tools-11 lane. Run through tools/verify.py.

Every request goes to a local server with invented data; links, copies, pastes and questions are
answered here. The home folder is temporary, and the PATH holds only the stand-ins made here for
`cast`, `orca`, `watchkey`, `openssl` and `security`. Nothing can reach an account, a browser, the
clipboard, a store of secrets or an installed program.
"""
import base64
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import hashlib
import io
import json
import os
from pathlib import Path
import secrets as chance
import socket
import ssl
import sys
from tempfile import TemporaryDirectory
from threading import Thread
import time
from urllib.parse import parse_qsl, unquote
from uuid import uuid4
import zipfile

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, mac_only, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
WINDOWS = os.name == "nt"


# --- helpers, for the most part those of news-01 ------------------------------------------------

class Site:
    """Canned answers by "METHOD host/path". An answer is JSON data or text, a finished tuple, or a
    function of (query, body, headers) that returns one of these."""

    def __init__(self, table=None):
        self.table, self.down, self.calls = table or {}, None, []

    def __call__(self, method, host, path, query, headers, body):
        key = f"{method} {host}{unquote(path)}"
        query = dict(parse_qsl(query, keep_blank_values=True))
        headers = {name.lower(): value for name, value in headers.items()}
        self.calls.append((key, query, json.loads(body) if body else None, headers))
        if self.down:
            return self.down
        answer = self.table.get(key)
        if callable(answer):
            answer = answer(*self.calls[-1][1:])
        if answer is None:
            return 404, {"message": f"no {key}"}
        return answer if isinstance(answer, tuple) else (200, answer)


@contextmanager
def drive(data, slug, site=None, secrets=(), path="", copies=False):
    """A running extension. `port.say` holds the answers of the user and the system. Afterwards no
    secret may be in a view, a host call or a file of the extension. With `copies` it may be in what
    is put into the clipboard."""
    say, home = {"response": 1, "clipboard": "", "selection": ""}, data / "home"
    home.mkdir(exist_ok=True)
    host = {f"host.{name}": True for name in (
        "shell.open", "shell.reveal", "settings.open", "clipboard.write", "clipboard.pasteText", "window.visibility",
        "window.launchCommand", "tray.set", "tray.remove")}
    host |= {"host.dialog.confirm": lambda _: {"response": say["response"]}, "host.clipboard.read": lambda _: {"text": say["clipboard"]},
             "host.selection.read": lambda _: {"text": say["selection"]}, "host.background.release": {"released": True},
             "host.background.retain": lambda params: {"retained": True, "key": params["key"]}}
    with web(site or Site()) as (origin, _):
        port = Port(BINS, LANE, slug, data / "store", host)
        port.env = {name: os.environ[name] for name in ("SYSTEMROOT", "WINDIR", "TEMP", "TMP", "TMPDIR") if name in os.environ}
        port.env |= {"PATH": str(path), "HOME": str(home), "USERPROFILE": str(home), "TEZBAR_PORT_FIXTURE_ORIGIN": origin}
        port.say, port.replies, inner = say, [], port.request

        def request(method, **params):
            reply = inner(method, **params)
            port.replies.append(reply)
            return reply
        port.request = request
        with port:
            yield port
        calls = [call for call in port.calls if not (copies and call[0] == "host.clipboard.write")]
        shown = json.dumps([port.replies, calls], ensure_ascii=False)
        for secret in secrets:
            assert secret not in shown, f"{secret} was shown"
    for file in (data / "store").rglob("*"):
        if file.is_file():
            raw = file.read_bytes()
            for secret in secrets:
                assert secret.encode() not in raw, f"{secret} is readable in {file.name}"


def item(view, title):
    found = [i for i in items(view) if i["title"] == title]
    assert found, f"No row {title!r} in {titles(view)}"
    return found[0]


def press(port, session, view, title, row=None, **values):
    return port.act(session, action(view, title, row and item(view, row)), **values)


def menu(view):
    return view["root"]["props"]["searchBarAccessory"]


def choose(port, session, view, value):
    return port.act(session, menu(view)["props"]["actionId"], value=value)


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


def options(view, name):
    ident = fields(view)[name]["id"]
    field = next(n for n in nodes(view["root"]) if n["props"].get("id") == ident)
    return [child["props"]["value"] for child in field["children"]]


def notice(reply):
    """What the app shows for a moment."""
    return " / ".join(": ".join(filter(None, (e.get("title"), e.get("message")))) for e in reply.get("effects") or [])


def facts(view):
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(view["root"]) if n["type"].endswith("Metadata.Label")}


def beside(view, row):
    root = next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == row)
    return next(n["props"]["markdown"] for n in nodes(root) if n["type"] == "List.Item.Detail")


def says(view):
    """The text of an empty list, of a Detail or of the descriptions in a form."""
    root = view["root"]
    if root["type"] == "Detail":
        return root["props"]["markdown"].replace("\\", "")
    if root["type"] == "Form":
        return " ".join(n["props"]["text"] for n in nodes(root) if n["type"] == "Form.Description")
    return " ".join(f"{e['title']} {e['description']}" for e in items(view, "List.EmptyView"))


def sections(view):
    return {n["props"]["title"]: [c["props"]["title"] for c in n["children"]] for n in nodes(view["root"]) if n["type"] == "List.Section"}


def notes(view, row):
    return [a.get("text") or a["tag"]["value"] for a in item(view, row)["accessories"]]


def used(port, method):
    return [params for name, params in port.calls if name == "host." + method]


def opened(port):
    return [params["target"] for params in used(port, "shell.open")]


def copied(port):
    return [params["text"] for params in used(port, "clipboard.write")]


def asked(port):
    return used(port, "dialog.confirm")


def offers(view, title, row=None):
    ids = item(view, row)["actionIds"] if row else None
    return any(a["title"] == title and (ids is None or a["id"] in ids) for a in view["actions"])


class Program:
    """A stand-in for a program. It records its arguments, its input and the address of the node in
    its environment, and answers from a table: the first words of the arguments, then the output or
    a list of output, error output, exit code and seconds to wait."""

    def __init__(self, folder, name, table=None):
        folder.mkdir(parents=True, exist_ok=True)
        self.path, self.table = folder / name, dict(table or {})
        self.log, self.store = folder / f"{name}.log", folder / f"{name}.json"
        self.log.mkdir(exist_ok=True)
        self.save()
        code = f"""import json, os, sys, time
args = sys.argv[1:]
given = sys.stdin.buffer.read().decode() if sys.stdin else ""
with open(os.path.join({str(self.log)!r}, f"{{time.time_ns():020d}}-{{os.getpid()}}"), "w", encoding="utf-8") as file:
    json.dump(dict(args=args, given=given, node=os.environ.get("ETH_RPC_URL")), file)
with open({str(self.store)!r}, encoding="utf-8") as file:
    answer = json.load(file)
for size in range(len(args), -1, -1):
    found = answer.get(" ".join(args[:size]))
    if found is not None:
        out, err, code, wait = [found, "", 0, 0] if isinstance(found, str) else [*found, 0][:4]
        time.sleep(wait)
        sys.stdout.buffer.write(out.encode())
        sys.stderr.buffer.write(err.encode())
        sys.exit(code)
sys.stderr.buffer.write(("no answer for " + ascii(args)).encode())
sys.exit(9)"""
        if not WINDOWS:
            self.path.write_text(f"#!{sys.executable}\n{code}", encoding="utf-8")
            self.path.chmod(0o755)
            return
        from pip._vendor import distlib
        archive = io.BytesIO()
        with zipfile.ZipFile(archive, "w") as bundle:
            bundle.writestr("__main__.py", code)
        # The windowless kind: no console flashes up, and pipes still work.
        stub = Path(distlib.__file__).with_name("w64.exe").read_bytes()
        python = Path(sys.executable).with_name("pythonw.exe")
        self.path = folder / f"{name}.exe"
        self.path.write_bytes(stub + f'#!"{python}"\r\n'.encode() + archive.getvalue())

    def save(self):
        self.store.write_text(json.dumps(self.table), encoding="utf-8")

    def say(self, words, answer):
        self.table[words] = answer
        self.save()

    def runs(self, *words):
        found = [json.loads(file.read_text(encoding="utf-8")) for file in sorted(self.log.iterdir())]
        return [one for one in found if one["args"][:len(words)] == list(words)]

    def args(self, *words):
        return [one["args"] for one in self.runs(*words)]


# --- certificate-viewer -------------------------------------------------------------------------

# An own small maker of certificates with keys on the curve P-256, so that no key lies in the source.
P = 2**256 - 2**224 + 2**192 + 2**96 - 1
N = 0xFFFFFFFF00000000FFFFFFFFFFFFFFFFBCE6FAADA7179E84F3B9CAC2FC632551
G = (0x6B17D1F2E12C4247F8BCE6E563A440F277037D812DEB33A0F4A13945D898C296, 0x4FE342E2FE1A7F9B8EE7EB4A7C0F9E162BCE33576B315ECECBB6406837BF51F5)


def plus(a, b):
    if a is None or b is None:
        return a or b
    if a[0] == b[0]:
        if a[1] != b[1]:
            return None
        slope = (3 * a[0] * a[0] - 3) * pow(2 * a[1], -1, P)
    else:
        slope = (b[1] - a[1]) * pow(b[0] - a[0], -1, P)
    x = (slope * slope - a[0] - b[0]) % P
    return x, (slope * (a[0] - x) - a[1]) % P


def times(number, point=G):
    total = None
    while number:
        if number & 1:
            total = plus(total, point)
        point, number = plus(point, point), number >> 1
    return total


def tlv(tag, *parts):
    body = b"".join(parts)
    size = len(body)
    length = bytes([size]) if size < 128 else bytes([0x80 + (size.bit_length() + 7) // 8]) + size.to_bytes((size.bit_length() + 7) // 8, "big")
    return bytes([tag]) + length + body


def seq(*parts):
    return tlv(0x30, *parts)


def number(value):
    return tlv(2, value.to_bytes(value.bit_length() // 8 + 1, "big"))


def oid(raw):
    first, second, *rest = map(int, raw.split("."))
    out = b""
    for part in [first * 40 + second, *rest]:
        group = [part & 0x7F]
        while part := part >> 7:
            group.append(part & 0x7F | 0x80)
        out += bytes(reversed(group))
    return tlv(6, out)


class Key:
    def __init__(self):
        self.number = chance.randbelow(N - 1) + 1
        x, y = times(self.number)
        self.point = b"\4" + x.to_bytes(32, "big") + y.to_bytes(32, "big")

    def sign(self, message):
        once = chance.randbelow(N - 1) + 1
        r = times(once)[0] % N
        s = pow(once, -1, N) * (int.from_bytes(hashlib.sha256(message).digest(), "big") + r * self.number) % N
        return seq(number(r), number(s))

    def pem(self):
        raw = seq(number(1), tlv(4, self.number.to_bytes(32, "big")), tlv(0xA0, oid("1.2.840.10045.3.1.7")), tlv(0xA1, tlv(3, b"\0", self.point)))
        kind = "EC PRIVATE" + " KEY"
        return f"-----BEGIN {kind}-----\n{base64.encodebytes(raw).decode()}-----END {kind}-----\n"


def certificate(subject, key, issuer, signer, authority=False, until="491231120000Z"):
    def name(text):
        return seq(tlv(0x31, seq(oid("2.5.4.3"), tlv(0x0C, text.encode()))))

    def extension(ident, *body):
        return seq(oid(ident), tlv(4, *body))
    algorithm = seq(oid("1.2.840.10045.4.3.2"))
    extensions = [extension("2.5.29.19", seq(tlv(1, b"\xff")) if authority else seq())]
    if not authority:
        extensions.append(extension("2.5.29.17", seq(tlv(0x82, b"a.example"), tlv(0x87, bytes([127, 0, 0, 1])))))
    body = seq(tlv(0xA0, number(2)), number(0xAB01), algorithm, name(issuer), seq(tlv(0x17, b"200101120000Z"), tlv(0x17, until.encode())), name(subject),
               seq(seq(oid("1.2.840.10045.2.1"), oid("1.2.840.10045.3.1.7")), tlv(3, b"\0", key.point)), tlv(0xA3, seq(*extensions)))
    return seq(body, algorithm, tlv(3, b"\0", signer.sign(body)))


def pem(der):
    encoded = base64.b64encode(der).decode()
    return "\n".join(["-----BEGIN CERTIFICATE-----", *(encoded[at:at + 64] for at in range(0, len(encoded), 64)), "-----END CERTIFICATE-----"]) + "\n"


@contextmanager
def server(folder, chain, key):
    """A server that speaks TLS and remembers what it is sent afterwards."""
    file = folder / "server.pem"
    file.write_text(key.pem() + "".join(map(pem, chain)))
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(file)
    listener, sent = socket.create_server(("127.0.0.1", 0)), []

    def serve():
        while True:
            try:
                raw, _ = listener.accept()
            except OSError:
                return
            try:
                with context.wrap_socket(raw, server_side=True) as peer:
                    peer.settimeout(5)
                    sent.append(peer.recv(1000))
            except OSError:
                sent.append(b"")
    Thread(target=serve, daemon=True).start()
    try:
        yield listener.getsockname()[1], sent
    finally:
        listener.close()


def test_certificates_from_the_clipboard(data):
    root, own = Key(), Key()
    good = pem(certificate("Пример, Inc", own, "Invented Root", root))
    late = pem(certificate("late.example", own, "Invented Root", root, until="210101120000Z"))
    broken = "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n"
    with drive(data, "certificate-viewer", path=data / "bin") as port:
        session, view = port.open("decode-certificate")
        assert "No Certificate Found Copy a certificate" in says(view)
        port.say["clipboard"] = "Привет"
        view = press(port, session, view, "Refresh")
        assert "holds no certificate" in says(view)
        port.say["clipboard"] = "see " + good
        view = press(port, session, view, "Refresh")
        assert item(view, "Subject")["subtitle"] == "CN=Пример\\, Inc" and item(view, "Issuer")["subtitle"] == "CN=Invented Root"
        assert item(view, "Serial Number")["subtitle"] == "00:AB:01" and item(view, "Named Curve")["subtitle"] == "P-256"
        assert sections(view)["Subject Alternative Name (2.5.29.17)"] == ["Critical", "DNS", "IP"]
        assert titles(port.search(session, "a.example")) == ["DNS"]
        view = port.search(session, "")
        press(port, session, view, "Copy DNS", "DNS")
        press(port, session, view, "Copy Certificate", "Subject")
        assert copied(port) == ["a.example", good]
        # The full report comes from OpenSSL, which gets the certificate through its input.
        view = press(port, session, view, "Show Details", "Subject")
        assert "OpenSSL Not Found" in says(view)
        openssl = Program(data / "bin", "openssl", {"x509 -text -noout": "Certificate:\n    Version: 3 (0x2)\n"})
        view = press(port, session, view, "Refresh")
        assert "Version: 3" in says(view) and openssl.runs() == [{"args": ["x509", "-text", "-noout"], "given": good, "node": None}]
        view = back(port, session, view)
        assert item(view, "Subject")
        # Several at once, one of them damaged.
        port.say["clipboard"] = good + broken + late
        session, view = port.open("decode-certificate")
        assert titles(view) == ["Certificate 1", "Certificate 2", "Certificate 3"]
        assert "cannot be read" in item(view, "Certificate 2")["subtitle"] and not item(view, "Certificate 2")["actionIds"]
        assert notes(view, "Certificate 1")[0].startswith("Expires: ") and notes(view, "Certificate 3")[0].startswith("Expired: ")
        view = press(port, session, view, "View Certificate", "Certificate 3")
        assert item(view, "Subject")["subtitle"] == "CN=late.example"


def test_certificates_of_a_server(data):
    root, own = Key(), Key()
    chain = [certificate("a.example", own, "Invented Root", root), certificate("Invented Root", root, "Invented Root", root, authority=True)]
    with drive(data, "certificate-viewer") as port:
        session, view = port.open("download-certificate")
        assert fields(view)["chain"]["defaultValue"] is True
        view = submit(port, session, view, "Download", {"url": "a b"}, error="Check the Form")
        assert "address of a server" in fields(view)["url"]["error"]
        with server(data, chain, own) as (place, sent):
            address = f"https://127.0.0.1:{place}/path?secret=1"
            view = submit(port, session, view, "Download", {"url": address})
            assert "Not trusted: no known certificate authority has issued it" in says(view).replace("*", "") and f"127.0.0.1, port {place}" in says(view)
            press(port, session, view, "Copy to Clipboard")
            assert copied(port) == [pem(chain[0]) + pem(chain[1])]
            shown = press(port, session, view, "Show Certificate")
            assert titles(shown) == ["Certificate 1", "Certificate 2"] and item(shown, "Certificate 2")["subtitle"] == "CN=Invented Root"
            view = back(port, session, back(port, session, shown))
            view = submit(port, session, view, "Download", {"chain": False})
            assert says(view).count("BEGIN CERTIFICATE") == 1
            assert item(press(port, session, view, "Show Certificate"), "Subject")["subtitle"] == "CN=a.example"
            limit = time.monotonic() + 10
            while len(sent) < 2 and time.monotonic() < limit:
                time.sleep(0.05)
            assert sent == [b"", b""], "nothing is sent to the server"
        session, view = port.open("download-certificate")
        view = submit(port, session, view, "Download", {"url": f"127.0.0.1:{place}"}, error="Download Failed")
        assert fields(view)["url"]["defaultValue"] == f"127.0.0.1:{place}"
        with server(data, [certificate("a.example", own, "Invented Root", root, until="210101120000Z")], own) as (place, _):
            view = submit(port, session, view, "Download", {"url": f"127.0.0.1:{place}"})
            assert "it has expired" in says(view)


# --- foundry-cast-cli ---------------------------------------------------------------------------

ALCHEMY = {"AlchemyAPIKey": "alch-5ecret"}
# The example of the web3.js manual, which everybody knows.
KNOWN_KEY = "4c0883a69102937d6231471b5dbb6204fe5129617082792ae468d01a3f362318"
WALLET = "0x2c7536E3605D9C16a7a3D7b1898e529396a65c23"
SIGNED = "0xb91467e570a6466aa9e9876cbcd013baba02900b8979d43fe208a4a4f339f5fd6007e74cd82e037b800186422fc2da167c747ef045e5d18a5f5d4300f8e1a0291c"
# Every command with what `cast` is given when each field holds a dash and its own name.
CAST = {
    "4byte Decode Calldata": "4byte-decode -- -calldata", "4byte Event": "4byte-event -- -topic0", "4byte": "4byte -- -selector",
    "ABI Encode arguments": "abi-encode -- -sig a b|c", "ABI Decode bytes": "abi-decode -- -sig -data", "ABI Decode Calldata": "calldata-decode -- -sig -calldata",
    "ABI Encode Calldata": "calldata -- -sig a b|c", "Storage": "storage -- -address -slot", "Balance": "balance --ether -- -address", "Nonce": "nonce -- -address",
    "Code": "code -- -address", "Find block by timestamp": "find-block -- -timestamp", "Current Gas Price": "gas-price", "Current Block Number": "block-number",
    "Block Base Fee": "base-fee -- -blockNumber", "Block Info": "block --json -- -blockNumber", "Block Age": "age -- -blockNumber",
    "ENS: Lookup Address": "lookup-address -- -address", "ENS: Resolve Name": "resolve-name -- -address", "Compute Address": "compute-address --nonce=-nonce -- -address",
    "Concat Hex": "--concat-hex -- a b|c",
    "Create2": "create2 --starts-with=-startsWith --ends-with=-endsWith --matching=-matching --deployer=-deployerAddress --case-sensitive --init-code=-initCode --init-code-hash=-initCodeHash",
    "Index of Mapping Entry": "index -- -keyType -key -slotNumber", "Keccak": "keccak -- -value", "Interface from ABI": "interface --pragma=-pragma -- -address",
    "Event Signatures": "sig-event -- -signature", "Function Signatures": "sig -- -signature",
    "Generate Vanity Wallet": "wallet vanity --starts-with=-startsWith --ends-with=-endsWith --nonce=-nonce",
    "Wallet Verify": "wallet verify --address=-address -- -message -signature",
}


def test_cast_commands(data):
    cast = Program(data / "bin", "cast", {"": "0xАнсвер"})
    with drive(data, "foundry-cast-cli", secrets=["alch-5ecret"], path=data / "bin") as port:
        session, view = port.open("index", preferences=ALCHEMY)
        assert set(titles(view)) == {*CAST, "New Wallet", "Wallet Address", "Sign message"}
        for name, wanted in CAST.items():
            form = press(port, session, view, "Open Command", name)
            typed = {}
            for field, props in fields(form).items():
                if field != "network":
                    typed[field] = True if "label" in props else "a 'b c'" if (field, name) == ("data", "Concat Hex") or field == "args" else f"-{field}"
            reply = submit(port, session, form, "Run", typed)
            one = cast.runs()[-1]
            assert one["args"] == [word.replace("|", " ") for word in wanted.split()], f"{name}: {one['args']}"
            online = "network" in fields(form) or name.startswith("ENS") or name == "Compute Address"
            assert one["node"] == ("https://eth-mainnet.g.alchemy.com/v2/alch-5ecret" if online else None), name
            assert name == "Generate Vanity Wallet" or "0xАнсвер" in says(reply), name
            view = back(port, session, reply)
        assert copied(port) == ["0xАнсвер"] * len(CAST) and len(asked(port)) == 1


def test_cast_trouble(data):
    with drive(data, "foundry-cast-cli", secrets=["alch-5ecret"], path=data / "bin") as port:
        session, view = port.open("index")
        assert sections(port.search(session, "gas"))["Block"] == ["Current Gas Price"]
        view = press(port, session, port.search(session, "balance"), "Open Command", "Balance")
        assert "cast Not Found" in says(view)
        press(port, session, view, "Open Foundry Installation")
        cast = Program(data / "bin", "cast", {"balance": ["", "error sending request for url (https://opt-mainnet.g.alchemy.com/v2/alch-5ecret)", 1]})
        view = press(port, session, view, "Refresh")
        view = submit(port, session, view, "Run", error="Check the Form")
        assert fields(view)["address"]["error"] == "Fill in: Address"
        view = submit(port, session, view, "Run", {"address": "beer.eth"}, error="Alchemy API Key Needed")
        assert not cast.runs()
        session, view = port.open("index", preferences=ALCHEMY)
        view = press(port, session, view, "Open Command", "Balance")
        assert options(view, "network") == ["1", "137", "10", "42161"]
        view = submit(port, session, view, "Run", {"address": "beer.eth", "network": "10"}, error="cast Failed")
        assert "g.alchemy.com/v2/•••" in notice(view) and fields(view)["address"]["defaultValue"] == "beer.eth"
        cast.say("balance", "1.5\n")
        view = submit(port, session, view, "Run")
        assert "1.5" in says(view) and copied(port) == ["1.5"] and cast.runs()[-1]["node"].startswith("https://opt-mainnet.")
        press(port, session, view, "Copy balance to Clipboard")
        press(port, session, view, "View Docs")
        assert copied(port) == ["1.5", "1.5"] and opened(port)[-1] == "https://book.getfoundry.sh/reference/cast/cast-balance"


def test_cast_wallets(data):
    cast = Program(data / "bin", "cast", {"wallet new": "Address: 0xNEW\nPrivate key: 0xnew-5ecret\n", "wallet vanity": "Starting to generate\nAddress: 0xDEAD\nPrivate key: 0xvan-5ecret\n",
                                          "wallet verify": ["", "Error: Validation failed", 1]})
    with drive(data, "foundry-cast-cli", secrets=[KNOWN_KEY, "new-5ecret", "van-5ecret"], path=data / "bin", copies=True) as port:
        session, view = port.open("index")
        view = press(port, session, view, "Create and Copy", "New Wallet")
        assert notice(view).startswith("Wallet Copied")
        assert copied(port) == ["Address: 0xNEW\nPrivate key: 0xnew-5ecret"]
        # A key never reaches another program.
        form = press(port, session, view, "Open Command", "Wallet Address")
        form = submit(port, session, form, "Run", {"privateKey": KNOWN_KEY[1:]}, error="Check the Form")
        assert fields(form)["privateKey"]["defaultValue"] == ""
        form = submit(port, session, form, "Run", {"privateKey": "0x" + KNOWN_KEY})
        assert WALLET in says(form) and copied(port)[-1] == WALLET
        view = back(port, session, form)
        form = press(port, session, view, "Open Command", "Sign message")
        port.say["response"] = 0
        form = submit(port, session, form, "Run", {"privateKey": KNOWN_KEY, "message": "Some data"})
        assert WALLET in asked(port)[-1]["message"] and "Some data" in asked(port)[-1]["message"] and len(copied(port)) == 2
        port.say["response"] = 1
        form = submit(port, session, form, "Run", {"privateKey": KNOWN_KEY})
        assert copied(port)[-1] == SIGNED and len(cast.runs()) == 1
        view = back(port, session, form)
        # A search is long work, so it asks first. What it finds is copied, not shown.
        form = press(port, session, view, "Open Command", "Generate Vanity Wallet")
        port.say["response"] = 0
        form = submit(port, session, form, "Run", {"startsWith": "dead"})
        assert not cast.runs("wallet", "vanity")
        port.say["response"] = 1
        form = submit(port, session, form, "Run")
        assert copied(port)[-1] == "Address: 0xDEAD\nPrivate key: 0xvan-5ecret"
        view = back(port, session, form)
        form = press(port, session, view, "Open Command", "Wallet Verify")
        form = submit(port, session, form, "Run", {"address": WALLET, "message": "Some data", "signature": SIGNED}, error="Not Verified")
        assert "Validation failed" in notice(form)
        cast.say("wallet verify", "Validation succeeded.\n")
        assert "Signature is valid!" in notice(submit(port, session, form, "Run"))


# --- watchkey -----------------------------------------------------------------------------------

RELEASES = "GET api.github.com/repos/Etheirystech/" + ("watchkey-win" if WINDOWS else "watchkey") + "/releases/latest"


def test_watchkey_get(data):
    site = Site({RELEASES: {"tag_name": "v1.2.0"}})
    with drive(data, "watchkey", site, secrets=["s3cret"], path=data / "bin", copies=True) as port:
        session, view = port.open("get-key")
        assert "watchkey Not Found" in says(view)
        press(port, session, view, "Open GitHub Page")
        assert opened(port)[0].startswith("https://github.com/Etheirystech/watchkey")
        tool = Program(data / "bin", "watchkey", {"--version": "watchkey 1.0.0", "list": ["", "The store is locked", 1], "get B_TOKEN": ["", "The question was cancelled", 1]})
        view = press(port, session, view, "Refresh")
        assert "The store is locked" in says(view)
        tool.say("list", "B_TOKEN\nА ключ 🔑\n")
        view = press(port, session, view, "Refresh")
        assert sections(view) == {"Keys": ["B_TOKEN", "А ключ 🔑"], "Update": ["watchkey 1.2.0 is available"]}
        press(port, session, view, "Open watchkey Releases", "watchkey 1.2.0 is available")
        assert opened(port)[-1].endswith("/releases/latest")
        view = press(port, session, view, "Copy to Clipboard", "B_TOKEN", error="watchkey Refused")
        assert "cancelled" in notice(view)
        tool.say("get B_TOKEN", "s3cret-ключ\n")
        view = press(port, session, view, "Copy to Clipboard", "B_TOKEN")
        assert copied(port) == ["s3cret-ключ"] and notice(view) == "Copied to Clipboard: B_TOKEN"
        assert sections(port.search(session, "ключ"))["Keys"] == ["А ключ 🔑"]
        # The question about a new version is not asked again so soon.
        before = len(site.calls)
        tool.say("--version", "watchkey 1.2.0")
        _, view = port.open("get-key")
        assert titles(view) == ["B_TOKEN", "А ключ 🔑"] and len(site.calls) == before


def test_watchkey_set(data):
    tool = Program(data / "bin", "watchkey", {"--version": "1.0.0", "list": "OLD\n", "set": ["", "cannot store s3cret here", 1]})
    with drive(data, "watchkey", secrets=["s3cret"], path=data / "bin") as port:
        session, view = port.open("set-key")
        view = submit(port, session, view, "Store Key", {"service": "--import", "value": "s3cret"}, error="Check the Form")
        assert "dash" in fields(view)["service"]["error"] and fields(view)["value"]["defaultValue"] == ""
        view = submit(port, session, view, "Store Key", {"service": "NEW KEY"}, error="Check the Form")
        assert not tool.runs("set")
        view = submit(port, session, view, "Store Key", {"value": "s3cret"}, error="watchkey Refused")
        assert "cannot store ••• here" in notice(view)
        tool.say("set", "")
        view = submit(port, session, view, "Store Key", {"value": " s3cret "})
        assert notice(view) == "Key Stored: NEW KEY" and fields(view)["service"]["defaultValue"] == "" and not asked(port)
        last = tool.runs("set")[-1]
        assert (last["args"], last["given"]) == (["set", "NEW KEY"], " s3cret ")
        # A name in use asks first, because the old secret is lost.
        port.say["response"] = 0
        submit(port, session, view, "Store Key", {"service": "OLD", "value": "s3cret"})
        assert "OLD" in asked(port)[-1]["title"] and len(tool.runs("set")) == 2
        port.say["response"] = 1
        submit(port, session, view, "Store Key", {"service": "OLD", "value": "s3cret"})
        assert len(tool.runs("set")) == 3
        # A new value for a known key.
        session, view = port.open("update-key")
        view = press(port, session, view, "Update Key", "OLD")
        assert "OLD" in says(view)
        view = submit(port, session, view, "Update Key", error="Check the Form")
        view = submit(port, session, view, "Update Key", {"value": "s3cret-2"})
        assert notice(view) == "Key Updated: OLD" and titles(view) == ["OLD"]
        last = tool.runs("set")[-1]
        assert (last["args"], last["given"]) == (["set", "OLD"], "s3cret-2")


def test_watchkey_delete(data):
    tool = Program(data / "bin", "watchkey", {"--version": "1.0.0", "list": "A\nB\n", "delete": ["", "No such key", 1]})
    with drive(data, "watchkey", path=data / "bin") as port:
        session, view = port.open("delete-key")
        port.say["response"] = 0
        press(port, session, view, "Delete Key", "B")
        assert "B" in asked(port)[0]["title"] and not tool.runs("delete")
        port.say["response"] = 1
        view = press(port, session, view, "Delete Key", "B", error="watchkey Refused")
        tool.say("delete", "")
        tool.say("list", "A\n")
        view = press(port, session, view, "Delete Key", "B")
        assert titles(view) == ["A"] and tool.args("delete") == [["delete", "B"]] * 2
        tool.say("delete", "")
        tool.say("list", "")
        assert "No Keys" in says(press(port, session, view, "Delete Key", "A"))


@mac_only
def test_watchkey_on_the_mac(data):
    tool = Program(data / "bin", "watchkey", {"--version": "1.0.0", "list": ["", "unknown command", 64], "set": ["", "No such item", 1]})
    entry = 'keychain: "/srv/x.keychain-db"\n    "acct"<blob>="%s"\n    "svce"<blob>="%s"\n'
    security = Program(data / "bin", "security", {"dump-keychain": entry % ("watchkey", "MINE") + entry % ("somebody", "Other")})
    with drive(data, "watchkey", path=data / "bin") as port:
        _, view = port.open("get-key")
        assert titles(view) == ["MINE"] and security.args() == [["dump-keychain"]]
        session, view = port.open("import-key")
        view = submit(port, session, view, "Import Key", {"service": "Mail"}, error="watchkey Refused")
        tool.say("set", "")
        view = submit(port, session, view, "Import Key")
        assert notice(view) == "Key Imported: Mail" and tool.args("set") == [["set", "Mail", "--import"]] * 2


# --- supabase -----------------------------------------------------------------------------------

def test_supabase(data):
    def project(ident, name, org, status="ACTIVE_HEALTHY"):
        return {"id": ident, "name": name, "organization_id": org, "region": "eu-west-1", "status": status, "created_at": "2024-03-05T12:00:00Z"}
    api = "GET api.supabase.com/v1/"
    site = Site({api + "projects": [project("aaa", "Магазин", "o2"), project("bbb", "Blog", "o1", "INACTIVE"), project("ccc", "Wiki", "o1"), 5],
                 api + "organizations": [{"id": "o1", "name": "Tea House"}, {"id": "o2", "name": "Кот 🐈"}],
                 api + "projects/aaa/branches": [{"id": "br1", "name": "main", "project_ref": "aaa", "is_default": True, "status": "FUNCTIONS_DEPLOYED", "updated_at": "2024-03-06T12:00:00Z"},
                                                 {"id": "br2", "name": "проба", "project_ref": "ddd", "status": "MIGRATIONS_FAILED"}]})
    key = {"accessToken": "sbp-5ecret"}
    with drive(data, "supabase", site, secrets=["sbp-5ecret"]) as port:
        session, view = port.open("list-projects")
        assert "Access Token Needed" in says(view) and not site.calls
        press(port, session, view, "Open Settings")
        site.down = (302, "", {"Location": "https://evil.example/steal"})
        session, view = port.open("list-projects", preferences=key)
        assert "The Address Has Moved" in says(view) and all(call[0].startswith(api) for call in site.calls)
        site.down = (401, {"message": "Invalid token sbp-5ecret"})
        view = press(port, session, view, "Refresh")
        assert "Not Accepted" in says(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        assert sections(view) == {"Tea House": ["Blog", "Wiki"], "Кот 🐈": ["Магазин"]} and site.calls[-1][3]["authorization"] == "Bearer sbp-5ecret"
        assert notes(view, "Blog")[0] == "Inactive" and item(view, "Blog")["subtitle"] == "eu-west-1"
        press(port, session, view, "Copy Project Ref", "Blog")
        press(port, session, view, "Copy Project URL", "Blog")
        press(port, session, view, "Open Dashboard", "Blog")
        assert copied(port) == ["bbb", "https://supabase.com/dashboard/project/bbb"] and opened(port) == ["https://supabase.com/dashboard/project/bbb"]
        assert titles(port.search(session, "кот мага")) == ["Магазин"]
        assert "No Matching Projects" in says(port.search(session, "zzz"))
        view = press(port, session, port.search(session, ""), "View Branches", "Магазин")
        assert titles(view) == ["main", "проба"] and notes(view, "main")[:2] == ["Default", "Functions deployed"]
        press(port, session, view, "Copy Branch ID", "проба")
        press(port, session, view, "Copy Project Ref", "проба")
        assert copied(port)[-2:] == ["br2", "ddd"]
        site.table[api + "projects/aaa/branches"] = {"not": "a list"}
        view = press(port, session, view, "Refresh")
        assert "Unexpected Answer" in says(view)
        assert "Магазин" in titles(back(port, session, view))
        site.table |= {api + "projects": [], api + "organizations": []}
        assert "No Projects" in says(press(port, session, port.search(session, ""), "Refresh"))


# --- tembo --------------------------------------------------------------------------------------

TEMBO = {"apiKey": "tembo-5ecret"}
TASKS = "GET api.tembo.io/public-api/task/list"


def tembo_site():
    def one(ident, title, solutions, hours):
        return {"id": ident, "title": title, "createdAt": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(time.time() - hours * 3600)), "solutions": solutions, "issueSource": {"name": "app"}}
    return Site({TASKS: {"issues": [one("t1", "Merged one", [{"status": "Success", "pullRequest": [{"status": "merged"}]}], 5), one("t2", "Почини 🐞", [], 1), one("t3", "Broken", [{"status": "Failed"}], 2)]},
                 "GET api.tembo.io/public-api/repository/list": {"codeRepositories": [{"id": "r1", "name": "app"}, {"id": "r2", "name": "веб"}]}})


def test_tembo_tasks(data):
    site = tembo_site()
    with drive(data, "tembo", site, secrets=["tembo-5ecret"]) as port:
        session, view = port.open("view-tasks")
        assert "Tembo API Key Needed" in says(view) and not site.calls
        site.down = (500, "x")
        session, view = port.open("view-tasks", preferences=TEMBO)
        assert "Service Trouble" in says(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["Почини 🐞", "Broken", "Merged one"] and notes(view, "Почини 🐞") == ["app", "0 solutions", "1h ago", "queued"]
        assert site.calls[-1][3]["authorization"] == "Bearer tembo-5ecret"
        press(port, session, view, "Open in Tembo", "Broken")
        press(port, session, view, "Copy Task URL", "Broken")
        assert opened(port) == copied(port) == ["https://app.tembo.io/tasks/t3"]
        view = choose(port, session, view, "recently-done")
        assert sections(view) == {"Recently Completed": ["Merged one"]}
        view = choose(port, session, view, "closed")
        assert "No Tasks" in says(view)
        choose(port, session, view, "failed")
        # Without a connection the last list is shown, and says so. It belongs to one key only.
        site.down = (503, "busy")
        session, view = port.open("view-tasks", preferences=TEMBO)
        assert titles(view) == ["Broken"] and menu(view)["props"]["value"] == "failed" and "not up to date" in view["root"]["children"][0]["props"]["subtitle"]
        _, view = port.open("view-tasks", preferences={"apiKey": "another"})
        assert "Service Trouble" in says(view)


def test_tembo_create(data):
    site = tembo_site()
    make = "POST api.tembo.io/public-api/task/create"

    def made():
        return [call[2] for call in site.calls if call[0] == make]
    with drive(data, "tembo", site, secrets=["tembo-5ecret"]) as port:
        session, view = port.open("create-task", preferences=TEMBO)
        assert options(view, "repository") == ["r1", "r2"]
        view = submit(port, session, view, "Create Task", error="Check the Form")
        port.say["response"] = 0
        long = "Почини экспорт " + "x" * 50
        submit(port, session, view, "Create Task", {"taskAssignment": long, "repository": "r2"})
        assert "веб" in asked(port)[-1]["message"] and not made()
        port.say["response"] = 1
        site.table[make] = (500, "x")
        view = submit(port, session, view, "Create Task", {"taskAssignment": long, "repository": "r2"}, error="No Confirmation")
        assert len(made()) == 1 and "Look at your tasks" in notice(view)
        site.table[make] = {"title": "Task: Почини"}
        view = submit(port, session, view, "Create Task")
        assert notice(view) == "Task Created: Task: Почини" and fields(view)["taskAssignment"]["defaultValue"] == ""
        assert made()[-1] == {"title": f"Task: {long[:50]}...", "prompt": long, "json": "{}", "queueRightAway": True, "codeRepoIds": ["r2"]}
        # A task can also be made while the repositories cannot be read.
        del site.table["GET api.tembo.io/public-api/repository/list"]
        session, view = port.open("create-task", preferences=TEMBO)
        assert "Not Found" in says(view) and "repository" not in fields(view)
        submit(port, session, view, "Create Task", {"taskAssignment": "Ещё"})
        assert made()[-1] == {"title": "Task: Ещё", "prompt": "Ещё", "json": "{}", "queueRightAway": True}


def test_tembo_menu(data):
    site = tembo_site()

    def bar():
        return used(port, "tray.set")[-1]

    def click(title):
        row = next(row for row in bar()["items"] if row["title"].startswith(title))
        port.request("background.event", resourceId="menubar-tasks", actionId=row["id"])
    with drive(data, "tembo", site, secrets=["tembo-5ecret"]) as port:
        port.open("menubar-tasks", error="Tembo API Key Needed")
        assert not port.calls
        _, reply = port.open("menubar-tasks", preferences=TEMBO)
        assert reply["mode"] == "no-view" and used(port, "background.retain")[0]["key"] == "menubar-tasks"
        shown = [row["title"] for row in bar()["items"]]
        assert bar()["title"] == "1" and shown[0] == "Active Tasks" and "Почини 🐞 · app · 1h ago" in shown and "Failed Tasks" in shown
        click("Почини")
        click("Open Tembo")
        assert opened(port) == ["https://app.tembo.io/tasks/t2", "https://app.tembo.io/"], opened(port)
        site.down = (503, "busy")
        click("Refresh Now")
        assert bar()["title"] == "1" and "not up to date" in bar()["tooltip"]
        site.down = None
        click("Refresh Now")
        assert "not up to date" not in bar()["tooltip"]
    # After a restart of the app the key comes from the protected file.
    with drive(data, "tembo", site, secrets=["tembo-5ecret"]) as port:
        assert port.request("background.activate", key="menubar-tasks", data={}) is True
        limit = time.monotonic() + 20
        while not used(port, "tray.set") and time.monotonic() < limit:
            port.open("view-tasks")
            time.sleep(0.05)
        assert bar()["title"] == "1"
        click("Remove This Item")
        assert used(port, "tray.remove") == [{"resourceId": "menubar-tasks"}] and used(port, "background.release")
    assert not list((data / "store").rglob("*.protected"))


# --- storybook-launcher -------------------------------------------------------------------------

def test_storybook(data):
    stories = {"stories": {"forms-button--big": {"id": "forms-button--big", "name": "Big", "kind": "Forms/Button"}, "forms-button--ёж": {"id": "forms-button--ёж", "name": "Ёж 🦔", "kind": "Forms/Button"},
                           "card--plain": {"id": "card--plain", "name": "Plain", "kind": "Card"}}}
    key = "GET books.example/design/stories.json"
    site = Site()
    with drive(data, "storybook-launcher", site) as port:
        session, view = port.open("index")
        assert "No Storybooks" in says(view)
        view = press(port, session, view, "Add Storybook")
        view = submit(port, session, view, "Add Storybook", {"name": "Дизайн", "url": "books.example"}, error="Check the Form")
        assert "https://" in fields(view)["url"]["error"] and fields(view)["name"]["defaultValue"] == "Дизайн"
        view = submit(port, session, view, "Add Storybook", {"url": "https://books.example/design/?path=/story/x"})
        assert notice(view) == "Storybook Added: Дизайн" and item(view, "Дизайн")["subtitle"] == "https://books.example/design"
        press(port, session, view, "Open in Browser", "Дизайн")
        assert "No stories.json" in says(press(port, session, view, "View Components", "Дизайн"))
        site.table[key] = "<html>"
        session, view = port.open("index")
        view = press(port, session, view, "View Components", "Дизайн")
        assert "Unexpected Answer" in says(view)
        site.table[key] = stories
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["Button", "Card"] and notes(view, "Button") == ["2 stories"]
        view = press(port, session, view, "View Stories", "Button")
        assert titles(port.search(session, "ёж")) == ["Ёж 🦔"]
        view = port.search(session, "")
        press(port, session, view, "Open Story", "Big")
        press(port, session, view, "Copy Story URL", "Big")
        assert opened(port) == ["https://books.example/design", "https://books.example/design/?path=/story/forms-button--big"] and copied(port) == opened(port)[1:]
        view = back(port, session, back(port, session, view))
        port.say["response"] = 0
        press(port, session, view, "Delete", "Дизайн")
        assert "Дизайн" in asked(port)[0]["title"] and titles(port.open("index")[1]) == ["Дизайн"]
        port.say["response"] = 1
        view = press(port, session, view, "Delete", "Дизайн")
        assert "No Storybooks" in says(view) and "No Storybooks" in says(port.open("index")[1])


# --- orca ---------------------------------------------------------------------------------------

class Orca(Program):
    """The command line of Orca inside its app, with the envelope of its answers."""

    def __init__(self, data):
        self.app = data / "orca" / "Orca.exe" if WINDOWS else data / "Orca.app"
        folder = data / "orca" / "resources" / "bin" if WINDOWS else self.app / "Contents" / "Resources" / "bin"
        super().__init__(folder, "orca")
        if WINDOWS:
            self.app.write_bytes(b"")
        self.folder = folder

    def ok(self, words, result):
        self.say(words, json.dumps({"ok": True, "result": result}))

    def bad(self, words, message):
        self.say(words, [json.dumps({"ok": False, "error": {"message": message}}), "", 1])


def in_front(port, orca):
    """Orca came to the front and Tezbar went away."""
    return opened(port)[-1:] == [str(orca.app)] and used(port, "window.visibility")[-1:] == [{"visible": False}]


def before(milliseconds):
    return int(time.time() * 1000) - milliseconds


def running(orca, state="waiting"):
    orca.ok("terminal list", {"terminals": [
        {"handle": "t1", "tabId": "a", "leafId": "1", "worktreePath": "/srv/app", "worktreeId": "w1", "title": "✳ Claude Code", "connected": True, "lastOutputAt": before(0), "agentIdentity": "claude", "branch": "refs/heads/main", "preview": "$ готово ```"},
        {"handle": "t2", "worktreePath": "/srv/web", "worktreeId": "w2", "title": "Тесты", "connected": False, "lastOutputAt": before(9000),"agentIdentity": "codex"},
        {"handle": "t3", "worktreePath": "/srv/web", "worktreeId": "w2", "title": "zsh", "lastOutputAt": 5}]})
    orca.ok("worktree ps", {"worktrees": [{"path": "/srv/app", "worktreeId": "w1", "unread": True, "agents": [
        {"paneKey": "a:1", "state": state, "stateStartedAt": before(125_000),"prompt": "Fix the bug 🐞", "toolName": "Bash", "orcaSessionId": "s1"}]}]})


def test_orca_agents(data):
    with drive(data, "orca", path=data / "none") as port:
        session, view = port.open("list-agents", preferences={"orcaPath": str(data / "nowhere")})
        assert "Orca Not Found" in says(view) and offers(view, "Open Settings")
    orca = Orca(data)
    with drive(data, "orca", path=orca.folder) as port:
        orca.say("terminal list", ["", "connect ECONNREFUSED", 1])
        orca.ok("worktree ps", {"worktrees": []})
        session, view = port.open("list-agents")
        assert "Could Not Reach Orca" in says(view) and "ECONNREFUSED" in says(view)
        running(orca)
        view = port.refresh(session)
        assert sections(view) == {"Waiting for input": ["Fix the bug 🐞"], "web": ["Тесты"]}, "a shell is no agent"
        assert notes(view, "Fix the bug 🐞") == ["2m", "claude"] and notes(view, "Тесты") == ["detached", "codex"] and item(view, "Fix the bug 🐞")["subtitle"] == "app · ⎇ main"
        assert "root" not in port.refresh(session), "nothing new, nothing drawn"
        orca.bad("terminal switch", "No such terminal")
        view = press(port, session, view, "Switch to Terminal in Orca", "Fix the bug 🐞", error="Orca Refused")
        assert not opened(port)
        orca.ok("terminal switch", {})
        press(port, session, view, "Switch to Terminal in Orca", "Fix the bug 🐞")
        assert orca.args("terminal", "switch")[-1] == ["terminal", "switch", "--terminal", "t1", "--json"] and in_front(port, orca)
        view = press(port, session, view, "Show Details", "Тесты")
        view = port.search(session, "bug")
        name = titles(view)[0]
        text = beside(view, name)
        assert name == "app: Fix the bug 🐞" and "**Task**" in text and "````\n$ готово ```\n````" in text and facts(view)["Blocked on"] == "Bash"
        view = press(port, session, view, "Hide Details", name)
        orca.bad("worktree set", "Unknown flag --read")
        view = press(port, session, view, "Mark as Read", "Fix the bug 🐞", error="Orca Is Too Old")
        orca.ok("worktree set", {})
        view = press(port, session, view, "Mark as Read", "Fix the bug 🐞")
        assert orca.args("worktree", "set")[-1] == ["worktree", "set", "--worktree", "id:w1", "--read", "--json"]
        press(port, session, view, "Copy Terminal Handle", "Fix the bug 🐞")
        assert copied(port) == ["t1"]
        orca.ok("agent read", {"state": "working", "entries": [{"kind": "message", "role": "user", "text": "Привет"}, {"kind": "message", "role": "assistant", "text": "Hello ![x](https://evil.example/p.png)"}]})
        talk = press(port, session, view, "Show Conversation", "Fix the bug 🐞")
        assert "**You**\n\nПривет" in says(talk) and "Hello [x]" in says(talk) and "Working…" in says(talk) and orca.args("agent", "read")[-1][:3] == ["agent", "read", "s1"]
        view = back(port, session, talk)
        view = choose(port, session, port.search(session, ""), "waiting")
        assert titles(view) == ["Fix the bug 🐞"]
        running(orca, "working")
        view = port.refresh(session)
        assert "Nobody Is Waiting" in says(view)
        press(port, session, view, "Open Orca")


def test_orca_summary(data):
    orca = Orca(data)
    running(orca)
    with drive(data, "orca", path=orca.folder) as port:
        port.open("agents-summary")
        launch = used(port, "window.launchCommand")
        assert [one["commandName"] for one in launch] == ["list-agents"]
        for mode, wanted in (("sessions", "❓ app: Fix the bug 🐞"), ("counts", "1 waiting")):
            preferences = {"summaryMode": mode, "agentFilter": "all-agents"}
            view = port.request("session.open", sessionId=str(uuid4()), commandName="list-agents", argumentValues={}, preferences=preferences, launchContext=launch[0]["launchContext"])
            assert wanted in json.dumps({key: value for key, value in view.items() if key != "root"}, ensure_ascii=False), mode


def test_orca_prompts(data):
    orca = Orca(data)
    orca.ok("repo list", {"repos": []})
    orca.ok("worktree list", {"worktrees": [{"repoId": "r1", "path": "/srv/app", "isMainWorktree": True}]})
    with drive(data, "orca", path=orca.folder) as port:
        session, view = port.open("add-prompt")
        assert "No Projects" in says(view)
        orca.ok("repo list", {"repos": [{"id": "r1", "path": "/srv/x", "displayName": "App"}, {"id": "r2", "path": "/srv/web"}]})
        view = press(port, session, view, "Refresh")
        view = submit(port, session, view, "Save Prompt", {"name": "Fix"}, error="Check the Form")
        assert fields(view)["prompt"]["error"] and options(view, "project") == ["r1", "r2"]
        view = submit(port, session, view, "Save Prompt", {"prompt": "--help Почини"})
        assert notice(view) == "Prompt Saved: Fix" and fields(view)["name"]["defaultValue"] == ""
        # What was chosen last is chosen again; the next one makes a worktree and takes the selection.
        view = submit(port, session, view, "Save Prompt", {"name": "Tree", "prompt": "Новая ветка!", "agent": "codex", "createWorktree": True, "extraSource": "selection"})
        assert fields(view)["agent"]["defaultValue"] == "codex" and fields(view)["createWorktree"]["defaultValue"] is True
        submit(port, session, view, "Save Prompt", {"name": "Go on", "prompt": "Дальше", "createWorktree": False, "target": "last", "askExtra": False})

        session, view = port.open("run-prompt")
        assert titles(view) == ["Go on", "Tree", "Fix"] and item(view, "Fix")["subtitle"] == "Claude · app"
        port.say["clipboard"] = "из буфера\n"
        extra = press(port, session, view, "Run Prompt", "Fix")
        assert fields(extra)["extra"]["defaultValue"] == "из буфера" and "--help" in says(extra)
        port.say["response"] = 0
        submit(port, session, extra, "Run Prompt")
        assert "Claude starts in app." in asked(port)[-1]["message"] and "из буфера" in asked(port)[-1]["message"] and not orca.args("agent", "launch")
        port.say["response"] = 1
        orca.bad("agent launch", "The agent is not installed")
        extra = submit(port, session, extra, "Run Prompt", error="Orca Refused")
        orca.ok("agent launch", {})
        view = submit(port, session, extra, "Run Prompt")
        assert notice(view) == "Prompt Sent: Claude started in app." and len(titles(view)) == 3
        assert orca.args("agent", "launch") == [["agent", "launch", "--agent", "claude", "--worktree", "path:/srv/app", "--prompt=--help Почини\n\nиз буфера", "--json"]] * 2

        port.say["selection"] = "выбрано"
        orca.ok("worktree create", {})
        view = press(port, session, view, "Run Prompt", "Tree")
        assert used(port, "window.visibility") == [{"visible": False}, {"visible": True}] and used(port, "selection.read")
        assert orca.args("worktree", "create") == [["worktree", "create", "--repo", "id:r1", "--name", "novaya-vetka", "--agent", "codex", "--prompt=Новая ветка!\n\nвыбрано", "--json"]]

        running(orca)
        orca.ok("terminal send", {})
        view = press(port, session, view, "Run Prompt", "Go on")
        assert "went to the agent in app" in notice(view) and orca.args("terminal", "send") == [["terminal", "send", "--terminal", "t1", "--text=Дальше", "--enter", "--json"]]
        # Text that was given with the command is used instead of a question.
        session, view = port.open("run-prompt", arguments={"extra": "быстро"})
        view = press(port, session, view, "Run Prompt", "Fix")
        assert orca.args("agent", "launch")[-1][-2] == "--prompt=--help Почини\n\nбыстро"
        for name in ("Go on", "Tree", "Fix"):
            view = press(port, session, view, "Delete Prompt", name)
        # With nothing saved there is only the form, and then there is something to run.
        assert "Fix" in asked(port)[-1]["title"] and "prompt" in fields(view) and "prompt" in fields(port.open("run-prompt")[1])
        view = submit(port, session, view, "Save Prompt", {"name": "First", "prompt": "x"})
        assert titles(view) == ["First"]


def bot_folder(data):
    folder = data / "home" / ".orca" / "bots" / "one"
    folder.mkdir(parents=True)
    (folder / "bot.json").write_text(json.dumps({"id": "b1", "name": "Помощник", "agent": "claude"}), encoding="utf-8")
    return str(folder)


def test_orca_bots(data):
    orca, folder = Orca(data), bot_folder(data)
    orca.ok("bot list", {"bots": [{"id": "b2", "name": "Asleep", "agent": "codex", "paused": True}, {"id": "b1", "name": "Помощник", "agent": "claude", "specialty": "Docs"}, {"id": "b3", "name": "Lost", "agent": "codex"}]})
    launch = ["agent", "launch", "--agent", "claude", "--worktree", f"path:{folder}", "--surface", "chat", "--prompt=Как дела?", "--json"]
    with drive(data, "orca", path=orca.folder) as port:
        session, view = port.open("ask-bot")
        assert titles(view) == ["Lost", "Помощник", "Asleep"] and notes(view, "Asleep") == ["codex", "Paused"]
        view = press(port, session, view, "Message Bot", "Asleep", error="Bot Is Paused")
        view = press(port, session, view, "Message Bot", "Lost", error="Bot Folder Not Found")
        form = press(port, session, view, "Message Bot", "Помощник")
        form = submit(port, session, form, "Send", error="Check the Form")
        port.say["response"] = 0
        form = submit(port, session, form, "Send", {"prompt": "Как дела?"})
        assert fields(form)["prompt"]["defaultValue"] == "Как дела?" and "Как дела?" in asked(port)[-1]["message"] and not orca.args("agent", "launch")
        port.say["response"] = 1
        orca.bad("agent launch", "No room")
        view = submit(port, session, form, "Send")
        assert "No room" in says(view)
        orca.ok("agent launch", {"outcome": {"sessionId": "s9"}})
        view = press(port, session, view, "Send Again")
        assert "is thinking" in says(view) and orca.args("agent", "launch") == [launch, launch]
        question = {"kind": "message", "role": "user", "text": "Как дела?"}
        orca.ok("agent read", {"state": "working", "entries": [question]})
        assert "root" not in port.refresh(session)
        orca.ok("agent read", {"state": "done", "entries": [question, {"kind": "message", "role": "assistant", "text": "**Хорошо** 🙂"}]})
        view = port.refresh(session)
        assert "**Хорошо** 🙂" in says(view) and not view["root"]["props"]["isLoading"]
        press(port, session, view, "Copy Reply")
        press(port, session, view, "Paste Reply")
        press(port, session, view, "Copy Session ID")
        assert copied(port) == ["**Хорошо** 🙂", "s9"] and used(port, "clipboard.pasteText") == [{"text": "**Хорошо** 🙂"}]
        assert "root" not in port.refresh(session) and len(orca.args("agent", "launch")) == 2, "a question is sent once"
        assert titles(port.open("ask-bot")[1])[0] == "Помощник", "the last bot comes first"


def test_orca_default_bot(data):
    orca, folder = Orca(data), bot_folder(data)
    orca.ok("bot list", {"bots": [{"id": "b1", "name": "Помощник", "agent": "claude"}]})
    orca.ok("agent launch", {"outcome": {"sessionId": "s9"}})
    question = {"prompt": "-v что нового?"}
    with drive(data, "orca", path=orca.folder) as port:
        _, view = port.open("ask-default-bot", preferences={"defaultBot": str(data)}, arguments=question)
        assert "Not an Orca Bot Folder" in says(view)
        session, view = port.open("ask-default-bot", preferences={"defaultBot": folder}, arguments=question)
        assert "Помощник is thinking" in says(view) and len(asked(port)) == 1 and orca.args("agent", "launch")[0][-2] == "--prompt=-v что нового?"
        # Some failed looks are forgiven, then it says so and can go on.
        orca.bad("agent read", "Session is locked")
        view = [port.refresh(session) for _ in range(3)][-1]
        assert "Session is locked" in says(view)
        orca.ok("agent read", {"state": "done", "entries": [{"kind": "message", "role": "user", "text": "?"}, {"kind": "error", "text": "Out of credits"}]})
        press(port, session, view, "Look Again")
        assert "Out of credits" in says(port.refresh(session))
        # Without a default the question goes to the bot that is picked.
        orca.ok("agent launch", {"outcome": {}})
        session, view = port.open("ask-default-bot", arguments=question)
        view = press(port, session, view, "Send Question", "Помощник")
        assert "runs in a terminal" in says(view) and len(orca.args("agent", "launch")) == 2


def test_orca_automations(data):
    orca = Orca(data)
    report = {"id": "a1", "name": "Отчёт", "enabled": True, "rrule": "FREQ=DAILY;BYHOUR=9", "prompt": "Собери отчёт", "agentId": "claude", "runContext": {"path": "/srv/app"}, "nextRunAt": before(-7_300_000)}
    orca.ok("automations list", {"automations": [{"id": "a2", "name": "Old", "enabled": False}, report], "items": [{"automationId": "a1", "usageSummary": {"lastRunStatus": "failed", "lastRunAt": before(60_000)}}]})
    orca.ok("automations show", {"automation": {**report, "prompt": "Собери новый отчёт"}})
    with drive(data, "orca", path=orca.folder) as port:
        session, view = port.open("list-automations")
        assert sections(view) == {"Enabled": ["Отчёт"], "Disabled": ["Old"]} and item(view, "Отчёт")["subtitle"] == "app · Daily at 09:00"
        assert notes(view, "Отчёт") == ["failed", "claude", "in 2h"]
        view = press(port, session, view, "Show Details", "Отчёт")
        assert "Собери отчёт" in beside(view, "Отчёт") and view["root"]["props"]["isShowingDetail"]
        assert port.open("list-automations")[1]["root"]["props"]["isShowingDetail"], "the choice is remembered"
        page = press(port, session, view, "Inspect Automation", "Отчёт")
        assert "Собери новый отчёт" in says(page) and facts(page)["Schedule"] == "Daily at 09:00" and orca.args("automations", "show")[-1][2] == "a1"
        view = back(port, session, page)
        port.say["response"] = 0
        press(port, session, view, "Run Now", "Отчёт")
        assert "Отчёт" in asked(port)[-1]["title"] and not orca.args("automations", "run")
        port.say["response"] = 1
        orca.bad("automations run", "It is running already")
        view = press(port, session, view, "Run Now", "Отчёт", error="Orca Refused")
        orca.ok("automations run", {})
        view = press(port, session, view, "Run Now", "Отчёт")
        assert notice(view) == "Automation Started: Отчёт" and orca.args("automations", "run") == [["automations", "run", "a1", "--json"]] * 2


def test_orca_without_an_answer(data):
    """Nobody knows whether a change without an answer happened, so it is not sent again."""
    orca = Orca(data)
    orca.ok("automations list", {"automations": [{"id": "a1", "name": "Slow"}]})
    orca.say("automations run", ["", "", 0, 60])
    with drive(data, "orca", path=orca.folder) as port:
        session, view = port.open("list-automations")
        view = press(port, session, view, "Run Now", "Slow", error="No Confirmation")
        assert "may have done this" in notice(view) and len(orca.args("automations", "run")) == 1


def test_orca_projects(data):
    orca = Orca(data)
    folder = data / "home" / "code" / "app"
    short = os.path.join("~", "code", "app")
    orca.ok("project list", {"projects": [{"id": "p1", "displayName": "App", "gitRemoteIdentity": {"remoteUrl": "https://name:t0ken@git.example.com/a/b.git"}}, {"id": "p2", "displayName": "Заметки", "kind": "folder"}]})
    orca.ok("project setups", {"setups": [{"projectId": "p1", "hostId": "local", "path": str(folder)}]})
    orca.ok("worktree list", {"worktrees": [{"id": "w1", "projectId": "p1", "path": str(folder), "branch": "refs/heads/main", "isMainWorktree": True}, {"id": "w2", "projectId": "p1", "displayName": "Правка", "branch": "refs/heads/fix", "isPinned": True, "path": "/srv/fix"}]})
    with drive(data, "orca", path=orca.folder, secrets=["t0ken"]) as port:
        session, view = port.open("list-projects")
        assert titles(view) == ["App", "Заметки"] and item(view, "App")["subtitle"] == short and notes(view, "App") == ["2 worktrees"] and notes(view, "Заметки") == ["Folder"]
        press(port, session, view, "Show Folder", "App")
        press(port, session, view, "Open in Browser", "App")
        assert used(port, "shell.reveal") == [{"path": str(folder)}] and opened(port) == ["https://git.example.com/a/b"]
        orca.bad("worktree activate", "No such worktree")
        view = press(port, session, view, "Focus in Orca", "App", error="Orca Refused")
        orca.ok("worktree activate", {})
        press(port, session, view, "Focus in Orca", "App")
        assert orca.args("worktree", "activate")[-1] == ["worktree", "activate", "--worktree", "id:w1", "--json"] and in_front(port, orca)
        view = press(port, session, view, "Show Worktrees", "App")
        assert titles(view) == ["main", "Правка"] and notes(view, "Правка") == ["Pinned", "/srv/fix"]
        press(port, session, view, "Copy Branch", "Правка")
        press(port, session, view, "Focus in Orca", "Правка")
        assert copied(port) == ["fix"] and orca.args("worktree", "activate")[-1][3] == "id:w2"
        assert titles(port.search(session, "fix")) == ["Правка"]


def test_orca_sessions(data):
    orca = Orca(data)
    orca.ok("search --index-status", {"enabled": False})
    orca.ok("search", {"hits": [{"sessionId": "s1", "agent": "claude", "title": "Экспорт", "cwd": "/srv/app", "updatedAt": before(7_300_000),"messageCount": 4, "resumeCommand": "claude --resume s1",
                                 "evidence": {"role": "user", "snippet": "почини [[экспорт]] *now*"}}], "page": {"hasMore": False}, "durationMs": 3.2})
    with drive(data, "orca", path=orca.folder) as port:
        session, view = port.open("search-sessions")
        assert "Session Search Is Off" in says(view)
        orca.ok("search --index-status", {"enabled": True, "filesIndexed": 12, "messagesIndexed": 90, "sessionsByAgent": {"codex": 3, "claude": 9}})
        view = press(port, session, view, "Refresh")
        assert "12 sessions with 90 messages" in says(view)
        view = port.search(session, "--экспорт")
        assert orca.args("search", "--query=--экспорт") == [["search", "--query=--экспорт", "--limit", "30", "--sort", "relevance", "--json"]]
        assert sections(view) == {"1 result · by relevance · 3 ms": ["Экспорт"]} and "**экспорт** \\*now\\*" in beside(view, "Экспорт") and facts(view)["Messages"] == "4"
        press(port, session, view, "Copy Resume Command", "Экспорт")
        press(port, session, view, "Paste Resume Command", "Экспорт")
        assert copied(port) == ["claude --resume s1"] and used(port, "clipboard.pasteText") == [{"text": "claude --resume s1"}]
        assert [n["props"]["value"] for n in menu(view)["children"]] == ["all", "claude", "codex"]
        view = choose(port, session, view, "codex")
        assert orca.args("search")[-1][-3:] == ["--agent", "codex", "--json"]
        view = press(port, session, view, "Sort by Newest", "Экспорт")
        assert orca.args("search")[-1][5] == "newest" and list(sections(view))[0].startswith("1 result · by time")
        view = press(port, session, view, "Hide Details", "Экспорт")
        assert notes(view, "Экспорт") == ["claude", "2h ago"]
        orca.ok("search", {"kind": "unavailable", "reason": "rebuilding"})
        assert "Orca says: rebuilding" in says(port.search(session, "x"))
        orca.ok("search", {"hits": []})
        assert "No Sessions Found" in says(port.search(session, "y"))


def together(tests, pool):
    """The same tests, but already running four at a time. Each has a folder and a server of its own,
    so none can disturb another."""
    def alone(test):
        with TemporaryDirectory(prefix="tezbar-w17-", ignore_cleanup_errors=True) as folder:
            test(Path(folder))

    def started(test):
        if getattr(test, "platform", sys.platform) != sys.platform:
            return test
        running = pool.submit(alone, test)

        def wait(_):
            running.result()
        wait.__name__ = test.__name__
        return wait
    return {name: started(test) for name, test in tests.items() if name.startswith("test_") and callable(test)}


if __name__ == "__main__":
    with ThreadPoolExecutor(4) as workers:
        run(together(dict(globals()), workers))
