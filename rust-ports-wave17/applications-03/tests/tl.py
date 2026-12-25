"""Telegram's binary format in both directions, driven by the schema lines in telegram.tl, and the
server's half of the password check. Values are plain dicts whose "_" names the constructor."""
import hashlib
from pathlib import Path
import re
import struct

BASIC = {"int", "long", "double", "string", "bytes", "Bool", "true", "#"}
BY_NAME, BY_ID, TYPES = {}, {}, {}

for _line in Path(__file__).with_name("telegram.tl").read_text(encoding="utf-8").splitlines():
    if _match := re.match(r"([\w.]+)#([0-9a-f]+) (.*?) ?= (.+);$", _line):
        _fields = [part.split(":", 1) for part in _match[3].split() if ":" in part and not part.startswith("{")]
        _entry = (_match[1], int(_match[2], 16), _fields)
        BY_NAME[_match[1]], BY_ID[_entry[1]] = _entry, _entry
        TYPES.setdefault(_match[4], []).append(_match[1])


def _string(raw):
    head = bytes([len(raw)]) if len(raw) < 254 else b"\xfe" + len(raw).to_bytes(3, "little")
    out = head + raw
    return out + b"\0" * (-len(out) % 4)


def _pack(kind, value):
    if kind == "int":
        return struct.pack("<i", value or 0)
    if kind == "long":
        return struct.pack("<q", value or 0)
    if kind == "double":
        return struct.pack("<d", value or 0)
    if kind in ("string", "bytes"):
        value = value or b""
        return _string(value.encode() if isinstance(value, str) else value)
    if kind == "Bool":
        return struct.pack("<I", BY_NAME["boolTrue" if value else "boolFalse"][1])
    if kind.startswith("Vector<"):
        value = value or []
        return struct.pack("<Ii", BY_NAME["vector"][1], len(value)) + b"".join(_pack(kind[7:-1], v) for v in value)
    if value is None and len(TYPES.get(kind, [])) >= 1:
        value = {"_": TYPES[kind][0]}  # a required record the test does not care about
    assert value is not None, f"{kind} needs a value"
    return pack(value)


def pack(value):
    """Bytes of a record. Fields that are left out are absent, zero or empty."""
    if isinstance(value, bool):
        return _pack("Bool", value)
    if isinstance(value, list):
        return _pack("Vector<any>", value)
    name, code, fields = BY_NAME[value["_"]]
    unknown = set(value) - {"_"} - {field for field, _ in fields}
    assert not unknown, f"{name} has no {unknown}"
    out = struct.pack("<I", code)
    for field, kind in fields:
        if kind == "#":
            bits = 0
            for other, rule in fields:
                if match := re.match(rf"{field}\.(\d+)\?", rule):
                    if value.get(other) not in (None, False):
                        bits |= 1 << int(match[1])
            out += struct.pack("<I", bits)
        elif "?" in kind:
            if value.get(field) not in (None, False) and not kind.endswith("?true"):
                out += _pack(kind.split("?")[1], value[field])
        else:
            out += _pack(kind, value.get(field))
    return out


class _Reader:
    def __init__(self, raw):
        self.raw, self.at = raw, 0

    def take(self, count):
        part = self.raw[self.at:self.at + count]
        assert len(part) == count, "the request ends too early"
        self.at += count
        return part

    def value(self, kind):
        if kind == "int":
            return struct.unpack("<i", self.take(4))[0]
        if kind == "#":
            return struct.unpack("<I", self.take(4))[0]
        if kind == "long":
            return struct.unpack("<q", self.take(8))[0]
        if kind == "double":
            return struct.unpack("<d", self.take(8))[0]
        if kind in ("string", "bytes"):
            size, head = self.take(1)[0], 1
            if size == 254:
                size, head = int.from_bytes(self.take(3), "little"), 4
            raw = self.take(size)
            self.take(-(size + head) % 4)
            return raw.decode() if kind == "string" else raw
        if kind.startswith("Vector<"):
            assert self.value("#") == BY_NAME["vector"][1]
            return [self.value(kind[7:-1]) for _ in range(self.value("int"))]
        name, _, fields = BY_ID[self.value("#")]
        if name in ("boolTrue", "boolFalse"):
            return name == "boolTrue"
        out = {"_": name}
        for field, rule in fields:
            if "?" in rule:
                flags, inner = rule.split("?")
                word, bit = flags.split(".")
                present = out[word] >> int(bit) & 1
                if inner == "true":
                    if present:
                        out[field] = True
                elif present:
                    out[field] = self.value(inner)
            else:
                out[field] = self.value(rule)
        return {key: item for key, item in out.items() if key not in ("flags", "flags2")}


def unpack(raw):
    reader = _Reader(raw)
    value = reader.value("request")
    assert reader.at == len(raw), "the request has more than its fields"
    return value


# The prime that Telegram uses for passwords, with generator 3.
PRIME = int(
    "c71caeb9c6b1c9048e6c522f70f13f73980d40238e3e21c14934d037563d930f48198a0aa7c14058229493d22530f4dbfa336f6e0ac9251395"
    "43aed44cce7c3720fd51f69458705ac68cd4fe6b6b13abdc9746512969328454f18faf8c595f642477fe96bb2a941d5bcd1d4ac8cc49880708fa"
    "9b378e3c4f3a9060bee67cf9a4a4a695811051907e162753b56b0f6b410dba74d8a84b2a14b3144e0ef1284754fd17ed950d5965b4b9dd46582d"
    "b1178d169c6bc465b0d6ff9ca3928fef5b9ae4e418fc15e83ebea0f87fa9ff5eed70050ded2849f47bf959d956850ce929851f0d8115f635b105"
    "ee2e4e15d04b2454bf6f4fadf034b10403119cd8e3b92fcc5b", 16)


def _long(number):
    return number.to_bytes(256, "big")


def _hash(*parts):
    return hashlib.sha256(b"".join(parts)).digest()


class Password:
    """The server's side of the password check: it knows a verifier, never the password."""

    def __init__(self, password, hint=""):
        self.salts, self.hint, self.secret, g = (b"first salt", b"second salt"), hint, 0x1234567 ** 40, 3
        one, two = self.salts
        inner = _hash(two, _hash(one, password.encode(), one), two)
        slow = hashlib.pbkdf2_hmac("sha512", inner, one, 100000)
        self.verifier = pow(g, int.from_bytes(_hash(two, slow, two), "big"), PRIME)
        multiplier = int.from_bytes(_hash(_long(PRIME), _long(g)), "big")
        self.public = (multiplier * self.verifier + pow(g, self.secret, PRIME)) % PRIME

    def question(self):
        algo = {"_": "passwordKdfAlgoSHA256SHA256PBKDF2HMACSHA512iter100000SHA256ModPow",
                "salt1": self.salts[0], "salt2": self.salts[1], "g": 3, "p": _long(PRIME)}
        return {"_": "account.password", "has_password": True, "current_algo": algo, "srp_B": _long(self.public), "srp_id": 77,
                "hint": self.hint, "new_algo": {"_": "passwordKdfAlgoUnknown"}, "new_secure_algo": {"_": "securePasswordKdfAlgoUnknown"},
                "secure_random": b"\x05" * 256}

    def proves(self, answer):
        theirs = answer["A"]
        mixed = int.from_bytes(_hash(theirs, _long(self.public)), "big")
        shared = pow(int.from_bytes(theirs, "big") * pow(self.verifier, mixed, PRIME), self.secret, PRIME)
        both = bytes(a ^ b for a, b in zip(_hash(_long(PRIME)), _hash(_long(3))))
        expected = _hash(both, _hash(self.salts[0]), _hash(self.salts[1]), theirs, _long(self.public), _hash(_long(shared)))
        return answer["srp_id"] == 77 and answer["M1"] == expected
