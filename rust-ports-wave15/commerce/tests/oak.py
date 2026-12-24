"""The other side of the Subnoto tunnel, written apart from the Rust code and without packages.

Test use only: nothing here is constant-time.
"""
import hashlib
import hmac
import secrets

P = 2**256 - 2**224 + 2**192 + 2**96 - 1
N = 0xFFFFFFFF00000000FFFFFFFFFFFFFFFFBCE6FAADA7179E84F3B9CAC2FC632551
G = (0x6B17D1F2E12C4247F8BCE6E563A440F277037D812DEB33A0F4A13945D898C296,
     0x4FE342E2FE1A7F9B8EE7EB4A7C0F9E162BCE33576B315ECECBB6406837BF51F5)


def add(a, b):
    if a is None or b is None:
        return a or b
    if a[0] == b[0]:
        if (a[1] + b[1]) % P == 0:
            return None
        slope = 3 * (a[0] * a[0] - 1) * pow(2 * a[1], -1, P)
    else:
        slope = (b[1] - a[1]) * pow(b[0] - a[0], -1, P)
    x = (slope * slope - a[0] - b[0]) % P
    return x, (slope * (a[0] - x) - a[1]) % P


def times(k, point):
    out = None
    while k:
        if k & 1:
            out = add(out, point)
        point = add(point, point)
        k >>= 1
    return out


def packed(point):
    return b"\x04" + point[0].to_bytes(32, "big") + point[1].to_bytes(32, "big")


def shared(secret, theirs):
    assert len(theirs) == 65 and theirs[0] == 4
    return times(secret, (int.from_bytes(theirs[1:33], "big"), int.from_bytes(theirs[33:], "big")))[0].to_bytes(32, "big")


def xtime(a):
    return (a << 1 ^ (0x11B if a & 0x80 else 0)) & 0xFF


def sbox():
    exp, log, x = [0] * 256, [0] * 256, 1
    for i in range(255):
        exp[i], log[x] = x, i
        x ^= xtime(x)
    out = [0x63]
    for a in range(1, 256):
        b = c = exp[(255 - log[a]) % 255]
        for _ in range(4):
            b = (b << 1 | b >> 7) & 0xFF
            c ^= b
        out.append(c ^ 0x63)
    return out


SBOX = sbox()


def expand(key):
    words, rcon = [list(key[i:i + 4]) for i in range(0, 32, 4)], 1
    for i in range(8, 60):
        word = words[-1]
        if i % 8 == 0:
            word = [SBOX[b] for b in word[1:] + word[:1]]
            word[0] ^= rcon
            rcon = xtime(rcon)
        elif i % 8 == 4:
            word = [SBOX[b] for b in word]
        words.append([a ^ b for a, b in zip(words[i - 8], word)])
    return [sum(words[i:i + 4], []) for i in range(0, 60, 4)]


def block(keys, data):
    state = [a ^ b for a, b in zip(data, keys[0])]
    for number, key in enumerate(keys[1:], 1):
        state = [SBOX[state[(i + 4 * (i % 4)) % 16]] for i in range(16)]
        if number < 14:
            mixed = []
            for c in range(0, 16, 4):
                col = state[c:c + 4]
                whole = col[0] ^ col[1] ^ col[2] ^ col[3]
                mixed += [col[i] ^ whole ^ xtime(col[i] ^ col[(i + 1) % 4]) for i in range(4)]
            state = mixed
        state = [a ^ b for a, b in zip(state, key)]
    return bytes(state)


def gcm(key, nonce, context, data):
    """The data with the key stream applied, and a function that gives the tag of a ciphertext."""
    keys = expand(key)
    h = int.from_bytes(block(keys, bytes(16)), "big")
    stream = b"".join(block(keys, nonce + (i + 2).to_bytes(4, "big")) for i in range((len(data) + 15) // 16))
    out = bytes(a ^ b for a, b in zip(data, stream))

    def tag(ciphertext):
        fill = lambda b: b + bytes(-len(b) % 16)
        text = fill(context) + fill(ciphertext) + (len(context) * 8).to_bytes(8, "big") + (len(ciphertext) * 8).to_bytes(8, "big")
        y = 0
        for i in range(0, len(text), 16):
            x, v, z = y ^ int.from_bytes(text[i:i + 16], "big"), h, 0
            for bit in range(127, -1, -1):
                if x >> bit & 1:
                    z ^= v
                v = v >> 1 ^ (0xE1 << 120 if v & 1 else 0)
            y = z
        return bytes(a ^ b for a, b in zip(y.to_bytes(16, "big"), block(keys, nonce + b"\0\0\0\1")))
    return out, tag


def seal(key, nonce, context, text):
    out, tag = gcm(key, nonce, context, text)
    return out + tag(out)


def unseal(key, nonce, context, data):
    out, tag = gcm(key, nonce, context, data[:-16])
    assert tag(data[:-16]) == data[-16:], "wrong tag"
    return out


def derive(salt, data):
    secret = hmac.digest(salt, data, "sha256")
    first = hmac.digest(secret, b"\1", "sha256")
    return first, hmac.digest(secret, first + b"\2", "sha256")


def field(number, body):
    size, length = b"", len(body)
    while length > 127:
        size += bytes([length & 127 | 128])
        length >>= 7
    return bytes([number << 3 | 2]) + size + bytes([length]) + body


def fields(data):
    """Only fields that hold bytes, which is all this protocol uses."""
    out, at = {}, 0
    while at < len(data):
        number, at, length, shift = data[at] >> 3, at + 1, 0, 0
        assert data[at - 1] & 7 == 2, "unexpected wire type"
        while True:
            length |= (data[at] & 127) << shift
            shift, at = shift + 7, at + 1
            if not data[at - 1] & 128:
                break
        out[number], at = data[at:at + length], at + length
    return out


class Noise:
    def __init__(self):
        self.hash = self.chain = b"Noise_NN_P256_AESGCM_SHA256".ljust(32, b"\0")
        self.key, self.count = b"", 0

    def mix_hash(self, data):
        self.hash = hashlib.sha256(self.hash + data).digest()

    def mix_key(self, data):
        self.chain, self.key = derive(self.chain, data)
        self.count = 0

    def crypt(self, work, data):
        out = work(self.key, self.count.to_bytes(4, "big") + bytes(8), self.hash, data)
        self.count += 1
        self.mix_hash(out if work is seal else data)
        return out


def message(key, count, text):
    zeros = -(len(text) + 1) % 32
    nonce = bytes(8) + count.to_bytes(4, "big")
    return field(3, field(1, seal(key, nonce, b"", text + bytes(zeros) + bytes([zeros]))) + field(3, nonce))


def opened(key, body):
    parts = fields(fields(body)[3])
    text = unseal(key, parts[3], b"", parts[1])
    return parts[3], text[:-1 - text[-1]]


class Server:
    """Answers `/tunnel/session` and opens what comes after it."""

    def __init__(self):
        self.read = self.write = None
        self.seen, self.sent = set(), 0

    def step(self, body):
        parts = fields(body)
        if 1 in parts:
            return field(1, b"")
        hello = fields(fields(parts[2])[1])
        noise = Noise()
        noise.mix_hash(b"\0")
        noise.mix_hash(hello[1])
        noise.mix_key(hello[1])
        assert noise.crypt(unseal, hello[3]) == b""
        secret = secrets.randbelow(N - 1) + 1
        public = packed(times(secret, G))
        noise.mix_hash(public)
        noise.mix_key(public)
        noise.mix_key(shared(secret, hello[1]))
        proof = noise.crypt(seal, b"")
        self.read, self.write = derive(noise.chain, b"")
        return field(2, field(1, field(1, public) + field(3, proof)))

    def open(self, body):
        nonce, text = opened(self.read, body)
        assert nonce not in self.seen, "a nonce was used twice"
        self.seen.add(nonce)
        return text

    def seal(self, text):
        self.sent += 1
        return message(self.write, self.sent, text)
