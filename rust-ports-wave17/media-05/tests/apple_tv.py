"""An Apple TV made of Python, for the tests: it listens on the loopback address only.

It pairs with a PIN, checks who connects, encrypts every message and keeps a list of what it was
asked to do. The cryptography is written after the RFCs named below and shares nothing with the
extension, so both sides have to agree on the real protocol. It is slow and not for real use.
"""
import hashlib
import hmac
import os
import plistlib
import socket
import struct
from threading import Lock, Thread

# --- RFC 7748 and RFC 8032: X25519 and Ed25519 --------------------------------------------------
P = 2 ** 255 - 19
L = 2 ** 252 + 27742317777372353535851937790883648493
D = -121665 * pow(121666, P - 2, P) % P
ROOT = pow(2, (P - 1) // 4, P)


def x25519(secret, point):
    k = int.from_bytes(secret, "little") & ~(1 << 255) & ~7 | (1 << 254)
    u = int.from_bytes(point, "little") & ((1 << 255) - 1)
    x2, z2, x3, z3, swap = 1, 0, u, 1, 0
    for bit in range(254, -1, -1):
        now = k >> bit & 1
        if swap ^ now:
            x2, x3, z2, z3 = x3, x2, z3, z2
        swap = now
        a, b, c, d = x2 + z2, x2 - z2, x3 + z3, x3 - z3
        aa, bb, da, cb = a * a % P, b * b % P, d * a % P, c * b % P
        e = aa - bb
        x3, z3 = (da + cb) ** 2 % P, u * (da - cb) ** 2 % P
        x2, z2 = aa * bb % P, e * (aa + 121665 * e) % P
    if swap:
        x2, x3, z2, z3 = x3, x2, z3, z2
    return (x2 * pow(z2, P - 2, P) % P).to_bytes(32, "little")


def add(p, q):
    a, b = (p[1] - p[0]) * (q[1] - q[0]) % P, (p[1] + p[0]) * (q[1] + q[0]) % P
    c, d = 2 * p[3] * q[3] * D % P, 2 * p[2] * q[2] % P
    e, f, g, h = b - a, d - c, d + c, b + a
    return e * f % P, g * h % P, f * g % P, e * h % P


def times(number, point):
    result = (0, 1, 1, 0)
    while number:
        if number & 1:
            result = add(result, point)
        point, number = add(point, point), number >> 1
    return result


def pack(point):
    inverse = pow(point[2], P - 2, P)
    x, y = point[0] * inverse % P, point[1] * inverse % P
    return (y | (x & 1) << 255).to_bytes(32, "little")


def unpack(data):
    y = int.from_bytes(data, "little")
    sign, y = y >> 255, y & ((1 << 255) - 1)
    square = (y * y - 1) * pow(D * y * y + 1, P - 2, P) % P
    x = pow(square, (P + 3) // 8, P)
    if (x * x - square) % P:
        x = x * ROOT % P
    assert (x * x - square) % P == 0
    if x & 1 != sign:
        x = P - x
    return x, y, 1, x * y % P


BASE = unpack((4 * pow(5, P - 2, P) % P).to_bytes(32, "little"))


def digest(*parts):
    return hashlib.sha512(b"".join(parts)).digest()


def number(*parts):
    return int.from_bytes(digest(*parts), "little") % L


def expand(seed):
    whole = digest(seed)
    return int.from_bytes(whole[:32], "little") & ~(1 << 255) & ~7 | (1 << 254), whole[32:]


def public(seed):
    return pack(times(expand(seed)[0], BASE))


def sign(seed, message):
    secret, prefix = expand(seed)
    r = number(prefix, message)
    point = pack(times(r, BASE))
    return point + ((r + number(point, public(seed), message) * secret) % L).to_bytes(32, "little")


def signed(key, signature, message):
    s = int.from_bytes(signature[32:], "little")
    right = add(unpack(signature[:32]), times(number(signature[:32], key, message), unpack(key)))
    return pack(times(s, BASE)) == pack(right)


# --- RFC 8439 and RFC 5869: ChaCha20-Poly1305 and HKDF ------------------------------------------
def block(key, counter, nonce):
    start = [0x61707865, 0x3320646E, 0x79622D32, 0x6B206574, *struct.unpack("<8L", key), counter, *struct.unpack("<3L", nonce)]
    state = start[:]

    def quarter(a, b, c, d):
        for x, y, z, shift in ((a, b, d, 16), (c, d, b, 12), (a, b, d, 8), (c, d, b, 7)):
            state[x] = state[x] + state[y] & 0xFFFFFFFF
            mixed = state[z] ^ state[x]
            state[z] = mixed << shift & 0xFFFFFFFF | mixed >> 32 - shift

    for _ in range(10):
        for places in ((0, 4, 8, 12), (1, 5, 9, 13), (2, 6, 10, 14), (3, 7, 11, 15), (0, 5, 10, 15), (1, 6, 11, 12), (2, 7, 8, 13), (3, 4, 9, 14)):
            quarter(*places)
    return struct.pack("<16L", *(a + b & 0xFFFFFFFF for a, b in zip(start, state)))


def stream(key, nonce, data):
    blocks = b"".join(block(key, 1 + at, nonce) for at in range((len(data) + 63) // 64))
    return bytes(a ^ b for a, b in zip(data, blocks))


def tag(key, nonce, extra, data):
    once = block(key, 0, nonce)
    r = int.from_bytes(once[:16], "little") & 0x0FFFFFFC0FFFFFFC0FFFFFFC0FFFFFFF
    pad = lambda part: part + bytes(-len(part) % 16)  # noqa: E731
    whole, total = pad(extra) + pad(data) + struct.pack("<QQ", len(extra), len(data)), 0
    for at in range(0, len(whole), 16):
        total = (total + int.from_bytes(whole[at:at + 16] + b"\1", "little")) * r % (2 ** 130 - 5)
    return (total + int.from_bytes(once[16:32], "little") & (1 << 128) - 1).to_bytes(16, "little")


def seal(key, nonce, data, extra=b""):
    data = stream(key, nonce, data)
    return data + tag(key, nonce, extra, data)


def unseal(key, nonce, data, extra=b""):
    data, given = data[:-16], data[-16:]
    assert hmac.compare_digest(tag(key, nonce, extra, data), given), "The message was not encrypted with this key"
    return stream(key, nonce, data)


def derive(secret, salt, info):
    first = hmac.new(salt.encode() or bytes(64), secret, hashlib.sha512).digest()
    return hmac.new(first, info.encode() + b"\1", hashlib.sha512).digest()[:32]


# --- the two encodings of the protocol ----------------------------------------------------------
def tlv(**values):
    tags = {"id": 1, "salt": 2, "key": 3, "proof": 4, "sealed": 5, "step": 6, "error": 7, "signature": 10}
    out = b""
    for name, value in values.items():
        for at in range(0, len(value), 255):
            piece = value[at:at + 255]
            out += bytes([tags[name], len(piece)]) + piece
    return out


def untlv(data):
    names = {0: "method", 1: "id", 2: "salt", 3: "key", 4: "proof", 5: "sealed", 6: "step", 7: "error", 10: "signature", 17: "name"}
    found = {}
    while data:
        name, length = names[data[0]], data[1]
        found[name] = found.get(name, b"") + data[2:2 + length]
        data = data[2 + length:]
    return found


def encode(value):
    if value is None:
        return b"\4"
    if isinstance(value, bool):
        return b"\1" if value else b"\2"
    if isinstance(value, int):
        return bytes([value + 8]) if value < 40 else b"\x33" + value.to_bytes(8, "little")
    if isinstance(value, float):
        return b"\x36" + struct.pack("<d", value)
    if isinstance(value, (str, bytes)):
        data = value.encode() if isinstance(value, str) else value
        short, long = (0x40, 0x62) if isinstance(value, str) else (0x70, 0x92)
        return (bytes([short + len(data)]) if len(data) <= 32 else bytes([long]) + struct.pack("<H", len(data))) + data
    if isinstance(value, list):
        return bytes([0xD0 + min(len(value), 15)]) + b"".join(map(encode, value)) + (b"\3" if len(value) >= 15 else b"")
    inside = b"".join(encode(key) + encode(one) for key, one in value.items())
    return bytes([0xE0 + min(len(value), 15)]) + inside + (b"\3" if len(value) >= 15 else b"")


def decode(data):
    seen, at = [], 0

    def take(count):
        nonlocal at
        at += count
        assert at <= len(data), "The message ends too early"
        return data[at - count:at]

    def little(width):
        return int.from_bytes(take(width), "little")

    def one():
        nonlocal at
        kind = take(1)[0]
        if kind in (1, 2, 4):
            return {1: True, 2: False, 4: None}[kind]
        if 8 <= kind < 0x30:
            return kind - 8
        if 0xA0 <= kind <= 0xC0:
            return seen[kind - 0xA0]
        if kind >= 0xD0:
            count, rows = kind & 15, []
            while len(rows) < count if count < 15 else data[at] != 3:
                rows.append(one() if kind < 0xE0 else (one(), one()))
            at += count == 15
            return rows if kind < 0xE0 else dict(rows)
        if 0x30 <= kind <= 0x33:
            value = little(1 << (kind & 15))
        elif kind == 0x36:
            value = struct.unpack("<d", take(8))[0]
        elif 0x40 <= kind <= 0x64:
            value = take(kind - 0x40 if kind <= 0x60 else little(kind & 15)).decode()
        elif 0x70 <= kind <= 0x94:
            value = take(kind - 0x70 if kind <= 0x90 else little(1 << (kind & 15) - 1))
        else:
            raise AssertionError(f"unknown kind {kind:#x}")
        if value not in seen:
            seen.append(value)
        return value

    value = one()
    assert at == len(data), "Something follows the message"
    return value


# --- the device ---------------------------------------------------------------------------------
PRIME = int("""FFFFFFFFFFFFFFFFC90FDAA22168C234C4C6628B80DC1CD129024E088A67CC74020BBEA63B139B22514A08798E3404DDEF9519B3CD3A431B302B0A6D
F25F14374FE1356D6D51C245E485B576625E7EC6F44C42E9A637ED6B0BFF5CB6F406B7EDEE386BFB5A899FA5AE9F24117C4B1FE649286651ECE45B3DC2007CB8
A163BF0598DA48361C55D39A69163FA8FD24CF5F83655D23DCA3AD961C62F356208552BB9ED529077096966D670C354E4ABC9804F1746C08CA18217C32905E46
2E36CE3BE39E772C180E86039B2783A2EC07A28FB5C55DF06F4C52C9DE2BCBF6955817183995497CEA956AE515D2261898FA051015728E5A8AAAC42DAD33170D
04507A33A85521ABDF1CBA64ECFB850458DBEF0A8AEA71575D060C7DB3970F85A6E1E4C7ABF5AE8CDB0933D71E8C94E04A25619DCEE3D2261AD2EE6BF12FFA06
D98A0864D87602733EC86A64521F2B18177B200CBBE117577A615D6C770988C0BAD946E208E24FA074E5AB3143DB5BFCE0FD108E4B82D120A93AD2CAFFFFFFFF
FFFFFFFF""".replace("\n", ""), 16)
UP, DOWN, LEFT, RIGHT, MENU, SELECT, HOME = range(1, 8)
UID = plistlib.UID


def big(value):
    return value.to_bytes(384, "big")


def archive(top, *objects):
    return plistlib.dumps({"$version": 100000, "$archiver": "NSKeyedArchiver", "$top": top, "$objects": ["$null", *objects]}, fmt=plistlib.FMT_BINARY)


class AppleTv:
    """`log` holds the requests as (name, content). `field` is the text of the marked text field, or
    None when none is marked; `pressed(button)` and `launched(target)` can be replaced to change
    what is on the screen; a target in `refused` is not opened."""

    def __init__(self, name="Гостиная 🙂", pin="1234"):
        self.name, self.pin, self.id, self.seed = name, pin, b"A1B2-TV", os.urandom(32)
        self.clients, self.log, self.apps, self.field, self.refused, self.report = {}, [], {}, None, set(), None
        self.silent, self.open, self.pins, self.wrong = False, [], 0, 0
        self.pressed = self.launched = lambda _: None
        self.server = None
        self.start()

    def start(self, port=0):
        """Begins to listen, on another port unless one is given, like an Apple TV after a restart."""
        self.server = socket.create_server(("127.0.0.1", port))
        self.port = self.server.getsockname()[1]
        Thread(target=self._accept, args=[self.server], daemon=True).start()

    def stop(self):
        for closing in [self.server, *self.open]:
            try:
                closing.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
            closing.close()
        self.open = []

    def device(self, **other):
        """What a search in the network finds."""
        return {"name": self.name, "address": "127.0.0.1", "port": self.port, "model": "J305AP", "ids": ["AA:BB"], **other}

    def done(self, *names):
        """The requests with these names, or all that come from an action."""
        quiet = ("_systemInfo", "_touchStart", "_sessionStart", "_tiStart", "_tiStop", "_interest", "TVRCSessionStart", "FetchCurrentNowPlayingInfoEvent", "FetchMediaControlStatus")
        return [(name, content) for name, content in list(self.log) if (name in names if names else name not in quiet)]

    def connected(self):
        """How many connections are open."""
        return sum(client.sock.fileno() != -1 for client in list(self.open))

    def presses(self):
        """The buttons that were pressed and let go."""
        rows = [(content["_hidC"], content["_hBtS"]) for _, content in self.done("_hidC")]
        assert [state for _, state in rows] == [1, 2] * (len(rows) // 2), rows
        return [button for button, state in rows if state == 1]

    def play(self, bundle=None, title=None, rate=1.0, offset=0.0, empty=False):
        """Something starts to play. Every client that asked for it is told."""
        self.report = "empty" if empty else {"bundle": bundle, "title": title, "rate": rate, "offset": offset}
        for client in list(self.open):
            if client._wants:
                try:
                    client._tell()
                except OSError:  # This one is just leaving; the others still want to know.
                    pass

    def _accept(self, server):
        while True:
            try:
                client, _ = server.accept()
            except OSError:
                return
            Thread(target=Client(self, client).serve, daemon=True).start()


class Client:
    def __init__(self, tv, sock):
        self.tv, self.sock, self.lock, self.keys, self._wants = tv, sock, Lock(), None, False
        self.sent = self.received = 0
        tv.open.append(self)

    def shutdown(self, how):
        self.sock.shutdown(how)

    def close(self):
        self.sock.close()

    def _read(self, count):
        data = b""
        while len(data) < count:
            piece = self.sock.recv(count - len(data))
            if not piece:
                raise EOFError
            data += piece
        return data

    def _send(self, kind, message):
        data = encode(message)
        with self.lock:
            head = bytes([kind]) + (len(data) + (16 if self.keys else 0)).to_bytes(3, "big")
            if self.keys:
                data = seal(self.keys[1], struct.pack("<QL", self.sent, 0), data, head)
                self.sent += 1
            self.sock.sendall(head + data)

    def serve(self):
        try:
            while True:
                head = self._read(4)
                data = self._read(int.from_bytes(head[1:], "big"))
                if self.tv.silent:
                    continue
                if self.keys:
                    data = unseal(self.keys[0], struct.pack("<QL", self.received, 0), data, head)
                    self.received += 1
                    self._message(decode(data))
                else:
                    self._handshake(head[0], untlv(decode(data)["_pd"]))
        except (EOFError, OSError):
            pass
        except Exception as error:  # A test looks at the log, so the reason belongs there.
            self.tv.log.append(("error", repr(error)))
        finally:
            if self in self.tv.open:
                self.tv.open.remove(self)
            self.sock.close()

    # Pairing with a PIN (3 and 4), then proving who one is (5 and 6).
    def _handshake(self, kind, data):
        tv, step = self.tv, data["step"][0]
        if kind == 3:
            tv.pins += 1
            self.salt, self.b = os.urandom(16), int.from_bytes(os.urandom(32), "big")
            x = int.from_bytes(digest(self.salt, digest(b"Pair-Setup:" + tv.pin.encode())), "big")
            self.v = pow(5, x, PRIME)
            k = int.from_bytes(digest(big(PRIME), big(5)), "big")
            self.B = big((k * self.v + pow(5, self.b, PRIME)) % PRIME)
            return self._send(4, {"_pd": tlv(step=b"\2", salt=self.salt, key=self.B)})
        if kind == 4 and step == 3:
            A = data["key"]
            u = int.from_bytes(digest(A, self.B), "big")
            self.K = digest(big(pow(int.from_bytes(A, "big") * pow(self.v, u, PRIME), self.b, PRIME)))
            mixed = bytes(a ^ b for a, b in zip(digest(big(PRIME)), digest(b"\5")))
            proof = digest(mixed, digest(b"Pair-Setup"), self.salt, A, self.B, self.K)
            if proof != data["proof"]:
                tv.wrong += 1
                return self._send(4, {"_pd": tlv(step=b"\4", error=b"\2")})
            return self._send(4, {"_pd": tlv(step=b"\4", proof=digest(A, proof, self.K))})
        if kind == 4:
            key = derive(self.K, "Pair-Setup-Encrypt-Salt", "Pair-Setup-Encrypt-Info")
            inside = untlv(unseal(key, b"\0\0\0\0PS-Msg05", data["sealed"]))
            message = derive(self.K, "Pair-Setup-Controller-Sign-Salt", "Pair-Setup-Controller-Sign-Info") + inside["id"] + inside["key"]
            assert signed(inside["key"], inside["signature"], message), "The signature of the client is wrong"
            tv.clients[inside["id"]] = (inside["key"], decode(inside["name"])["name"])
            message = derive(self.K, "Pair-Setup-Accessory-Sign-Salt", "Pair-Setup-Accessory-Sign-Info") + tv.id + public(tv.seed)
            answer = tlv(id=tv.id, key=public(tv.seed), signature=sign(tv.seed, message))
            return self._send(4, {"_pd": tlv(step=b"\6", sealed=seal(key, b"\0\0\0\0PS-Msg06", answer))})
        if kind == 5:
            secret, self.theirs = os.urandom(32), data["key"]
            self.ours = x25519(secret, (9).to_bytes(32, "little"))
            self.shared = x25519(secret, self.theirs)
            self.key = derive(self.shared, "Pair-Verify-Encrypt-Salt", "Pair-Verify-Encrypt-Info")
            answer = tlv(id=tv.id, signature=sign(tv.seed, self.ours + tv.id + self.theirs))
            return self._send(6, {"_pd": tlv(step=b"\2", key=self.ours, sealed=seal(self.key, b"\0\0\0\0PV-Msg02", answer))})
        inside = untlv(unseal(self.key, b"\0\0\0\0PV-Msg03", data["sealed"]))
        known = tv.clients.get(inside["id"])
        if not known or not signed(known[0], inside["signature"], self.theirs + inside["id"] + self.ours):
            return self._send(6, {"_pd": tlv(step=b"\4", error=b"\2")})
        self._send(6, {"_pd": tlv(step=b"\4")})
        self.keys = derive(self.shared, "", "ClientEncrypt-main"), derive(self.shared, "", "ServerEncrypt-main")

    def _tell(self):
        report, moment = self.tv.report, 0.0
        if report == "empty" or report is None:
            data = archive({"root": UID(0)})
        else:
            import time
            moment = time.time() - 978307200
            objects = [{"metadata": UID(2), "playbackRate": report["rate"]}, {"bundleID": UID(3 if report["bundle"] else 0), "title": UID(4 if report["title"] else 0), "timeOffset": report["offset"], "timestamp": moment}, report["bundle"] or "", report["title"] or ""]
            data = archive({"root": UID(1)}, *objects)
        self._send(8, {"_i": "NowPlayingInfo", "_t": 1, "_c": {"NowPlayingInfoKey": data}, "_x": 1})

    def _message(self, message):
        tv, name, content = self.tv, message["_i"], message["_c"]
        tv.log.append((name, content))
        answer, error = {}, None
        if name == "_interest" and "NowPlayingInfo" in content["_regEvents"]:
            self._wants = True
        elif name == "_tiC":
            edit = plistlib.loads(content["_tiD"])
            objects = edit["$objects"]
            change = objects[edit["$top"]["textOperations"].data]
            assert objects[change["targetSessionUUID"].data]["NS.uuidbytes"] == b"u" * 16, "Another session"
            if "textToAssert" in change:
                tv.field = objects[change["textToAssert"].data]
            keys = objects[change["keyboardOutput"].data]
            if "insertionText" in keys:
                tv.field += objects[keys["insertionText"].data]
        elif name == "_tiStart" and tv.field is not None:
            state = [{"docSt": UID(2)}, {"contextBeforeInput": UID(3)}, tv.field]
            answer = {"_tiD": archive({"sessionUUID": b"u" * 16, "documentState": UID(1)}, *state)}
        elif name == "_hidC" and content["_hBtS"] == 2:
            tv.pressed(content["_hidC"])
        elif name == "_launchApp":
            target = content.get("_urlS") or content["_bundleID"]
            if target in tv.refused:
                error = {"_ec": 4, "_ed": "FBSOpenApplicationErrorDomain"}
            else:
                tv.launched(target)
        elif name == "FetchLaunchableApplicationsEvent":
            assert any(one == "TVRCSessionStart" for one, _ in tv.log), "The apps need a session"
            answer = tv.apps
        elif name == "FetchMediaControlStatus":
            answer = {"MediaControlFlags": 256 if tv.report == "empty" else 0}
        if message["_t"] == 2:
            reply = {"_i": name, "_t": 3, "_c": answer, "_x": message["_x"]}
            self._send(8, {**reply, "_eu": error} if error else reply)
        if name == "FetchCurrentNowPlayingInfoEvent" and self._wants and tv.report is not None:
            self._tell()


if __name__ == "__main__":
    # The examples of the RFCs.
    H = bytes.fromhex
    assert x25519(H("a546e36bf0527c9d3b16154b82465edd62144c0ac1fc5a18506a2244ba449ac4"), H("e6db6867583030db3594c1a424b15f7c726624ec26b3353b10a903a6d0ab1c4c")).hex() == "c3da55379de9c6908e94ea4df28d084f32eccf03491c71f754b4075577a28552"
    seed = H("4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb")
    assert public(seed).hex() == "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c"
    assert sign(seed, b"\x72").hex().startswith("92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da")
    assert signed(public(seed), sign(seed, b"\x72"), b"\x72")
    text = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it."
    sealed = seal(bytes(range(0x80, 0xA0)), H("070000004041424344454647"), text, H("50515253c0c1c2c3c4c5c6c7"))
    assert sealed[-16:].hex() == "1ae10b594f09e26a7e902ecbd0600691"
    value = {"a": ["x" * 40, b"y" * 40, 1, 300, 2.5, None, True], "b": {}}
    assert decode(encode(value)) == value
    print("The Apple TV of the tests works")
