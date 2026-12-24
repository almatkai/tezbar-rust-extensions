"""Run the three JWT commands with synthetic tokens and keys."""

import argparse
import base64
import hashlib
import hmac
import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
from uuid import uuid4


def b64(bytes_):
    return base64.urlsafe_b64encode(bytes_).decode().rstrip("=")


def compact(header, payload, secret):
    message = ".".join(b64(json.dumps(value).encode()) for value in (header, payload))
    return message + "." + b64(hmac.digest(secret.encode(), message.encode(), hashlib.sha256))


def asymmetric_cases():
    from cryptography.hazmat.primitives import hashes, serialization
    from cryptography.hazmat.primitives.asymmetric import ec, padding, rsa, utils

    rsa_key = rsa.generate_private_key(public_exponent=65537, key_size=2048)

    def convert_ecdsa(raw, size):
        assert len(raw) == 2 * size
        return utils.encode_dss_signature(int.from_bytes(raw[:size]), int.from_bytes(raw[size:]))

    for name, key, options, convert in (
        ("RS256", rsa_key, (padding.PKCS1v15(), hashes.SHA256()), bytes),
        ("PS256", rsa_key, (padding.PSS(mgf=padding.MGF1(hashes.SHA256()),
                                      salt_length=padding.PSS.DIGEST_LENGTH), hashes.SHA256()), bytes),
        ("ES256", ec.generate_private_key(ec.SECP256R1()), (ec.ECDSA(hashes.SHA256()),),
         lambda raw: convert_ecdsa(raw, 32)),
        ("ES384", ec.generate_private_key(ec.SECP384R1()), (ec.ECDSA(hashes.SHA384()),),
         lambda raw: convert_ecdsa(raw, 48)),
    ):
        private = key.private_bytes(serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8,
                                    serialization.NoEncryption()).decode()
        public_key = key.public_key()
        public = public_key.public_bytes(serialization.Encoding.PEM,
                                         serialization.PublicFormat.SubjectPublicKeyInfo).decode()
        yield name, private, public, public_key, options, convert


def app(binary, asymmetric):
    identity = "com.tezbar.native.jwt-decoder"
    platform = "aarch64-apple-darwin" if sys.platform == "darwin" else "x86_64-pc-windows-msvc"
    secret = "synthetic-key-" * 5
    header = {"typ": "JWT", "alg": "HS256", "kid": "fixture"}
    claims = {"iss": "fixture-issuer", "sub": "fixture-initial", "exp": 123}
    raw = compact(header, claims, secret)
    with TemporaryDirectory() as folder, subprocess.Popen(
        [binary], stdin=subprocess.PIPE, stdout=subprocess.PIPE
    ) as process:
        def receive():
            return json.loads(process.stdout.readline())

        def send(message):
            process.stdin.write((json.dumps(message) + "\n").encode())
            process.stdin.flush()

        def request(method, params, callback=None):
            request_id = f"h:{uuid4()}"
            send(dict(type="request", id=request_id, method=method, params=params))
            if callback:
                call = receive()
                assert call["type"] == "request", call
                result = callback(call)
                send(dict(type="response", id=call["id"], result=result))
            response = receive()
            assert response["id"] == request_id and "error" not in response, response
            return response["result"]

        def open_command(command, session):
            def read_clipboard(call):
                assert call["method"] == "host.clipboard.read" and call["params"] == {"format": "text"}
                return raw
            return request("session.open", {"sessionId": session, "commandName": command}, read_clipboard)

        def call(session, operation, payload, callback=None):
            return request("session.call", {
                "sessionId": session, "operation": operation, "payload": payload,
            }, callback)

        def invoke(session, action, values=None, callback=None):
            return call(session, "extension:invoke-action", {
                "actionId": action, "formValues": values or {},
            }, callback)

        def copied_payload(call):
            assert call["method"] == "host.clipboard.write"
            assert json.loads(call["params"]["text"]) == claims
            return True

        def form_fields(view):
            return {child["props"].get("id", "status"): child["props"] for child in view["root"]["children"]}

        try:
            hello = receive()
            assert hello["id"] == identity and hello["protocol"] == 1
            assert request("initialize", {
                "protocol": 1, "extensionId": identity, "platform": platform,
                "dataDir": folder, "tempDir": folder, "packageDir": folder,
                "grantedCapabilities": ["clipboard.read", "clipboard.write"],
            })["ready"]
            detail = open_command("jwt-view", "view")
            assert "fixture-initial" in detail["root"]["props"]["markdown"]
            assert invoke("view", "payload", callback=copied_payload)["mode"] == "unchanged"
            listing = open_command("jwt-list", "list")
            assert [section["props"]["title"] for section in listing["root"]["children"]] == ["Header", "Payload"]
            matching = call("list", "extension:search-text-changed", {"searchText": "Issuer"})
            assert [item["props"]["title"] for item in matching["root"]["children"][0]["children"]] == ["iss"]
            debug = form_fields(open_command("debug", "editor"))
            assert "Signature unchecked" in debug["status"]["text"]
            checked = form_fields(invoke("editor", "verify", {"jwt": raw, "secret": secret}))
            assert checked["status"]["text"] == "Signature valid"
            rejected = form_fields(invoke("editor", "verify", {"jwt": raw, "secret": "wrong-key-" * 6}))
            assert rejected["status"]["text"] == "Signature invalid"
            edited = dict(claims, sub="fixture-edited")
            signed = form_fields(invoke("editor", "sign", {
                "header": json.dumps(header), "payload": json.dumps(edited), "secret": secret,
            }))
            assert signed["status"]["text"] == "Signed JWT created"
            message, signature = signed["jwt"]["defaultValue"].rsplit(".", 1)
            assert hmac.compare_digest(signature, b64(hmac.digest(secret.encode(), message.encode(), hashlib.sha256)))
            assert signed["secret"]["defaultValue"] == ""
            if asymmetric:
                for algorithm, private, public, key, options, convert in asymmetric_cases():
                    fields = form_fields(invoke("editor", "sign", {
                        "header": json.dumps({"alg": algorithm}), "payload": json.dumps(edited),
                        "privateKey": private,
                    }))
                    token = fields["jwt"]["defaultValue"]
                    message, signature = token.rsplit(".", 1)
                    raw_signature = base64.urlsafe_b64decode(signature + "=" * (-len(signature) % 4))
                    key.verify(convert(raw_signature), message.encode(), *options)
                    verified = form_fields(invoke("editor", "verify", {"jwt": token, "publicKey": public}))
                    assert verified["status"]["text"] == "Signature valid"
            request("shutdown", {})
            assert process.wait(timeout=10) == 0
        finally:
            if process.poll() is None:
                process.kill()
    print("JWT view, claim search, signing, and signature verification passed")


if __name__ == "__main__":
    suffix = ".exe" if os.name == "nt" else ""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", nargs="?", type=Path,
                        default=Path(__file__).parent / f"target/debug/tezbar-jwt-decoder{suffix}")
    parser.add_argument("--asymmetric", action="store_true", help="Include cross-checks with Python cryptography")
    args = parser.parse_args()
    app(args.binary.resolve(), args.asymmetric)
