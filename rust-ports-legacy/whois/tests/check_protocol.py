"""Exercise Whois with disposable profiles and a local RDAP service."""
import argparse
import importlib.util
import json
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Thread

ROOT = Path(__file__).resolve().parents[1]
HARNESS = ROOT.parents[1] / "rust-ports-wave4/search-reference/tests/test_protocol.py"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bins", type=Path)
    parser.add_argument("--production", action="store_true")
    args = parser.parse_args()
    spec = importlib.util.spec_from_file_location("wire", HARNESS)
    wire = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(wire)
    wire.ROOT = ROOT.parent
    wire.BINS = args.bins.resolve(strict=True)
    calls = []

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            calls.append(self.path)
            replies = {
                "/rdap/dns.json": {"services": [[["com"], ["https://fixture.example/rdap/"]]]},
                "/rdap/ipv4.json": {"services": [[["1.0.0.0/8"], ["https://fixture.example/rdap/"]]]},
                "/rdap/domain/example.com": {"objectClassName":"domain","ldhName": "EXAMPLE.COM", "nameservers": [{"ldhName": "a.iana-servers.net"}], "events": [{"eventAction":"registration","eventDate":"1995-08-14"}]},
                "/rdap/domain/fake.com": {"errorCode": 403},
                "/rdap/ip/1.1.1.1": {"objectClassName":"ip network","name": "Fixture Network", "startAddress": "1.1.1.0", "endAddress": "1.1.1.255"},
            }
            if self.path not in replies:
                self.send_error(404)
                return
            body = json.dumps(replies[self.path]).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/rdap+json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    with TemporaryDirectory(prefix="tezbar-rdap-qa-") as data:
        if args.production:
            with wire.Process("whois", Path(data), "") as worker:
                assert worker.open("start", "whois")["root"]["type"] == "Form"
                invalid = worker.open("invalid", "whois", arguments={"input": "127.0.0.1"})
                assert "public IP" in invalid["root"]["props"]["markdown"]
            return
        with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
            thread = Thread(target=server.serve_forever, daemon=True)
            thread.start()
            origin = f"http://127.0.0.1:{server.server_port}/"
            effects = {"host.clipboard.write": lambda _: {"ok": True},
                       "host.shell.open": lambda _: {"ok": True}}
            try:
                with wire.Process("whois", Path(data), "", effects=effects,
                                  TEZBAR_WHOIS_FIXTURE_ORIGIN=origin) as worker:
                    view = worker.open("form", "whois")
                    assert view["root"]["type"] == "Form"
                    result = worker.act("form", "lookup", input="https://www.Example.com/about")
                    assert "a.iana-servers.net" in repr(result)
                    worker.act("form", "copy")
                    assert "registration: 1995-08-14" in worker.calls[-1][1]["text"]
                    failed = worker.open("unregistered", "whois", arguments={"input": "absent.com"},
                        preferences={"registrarName":"Example Registrar","registrarUrl":"https://registrar.example/check?name={domain}"})
                    assert "No RDAP registration" in failed["root"]["props"]["markdown"]
                    worker.act("unregistered", "registrar")
                    assert worker.calls[-1] == ("host.shell.open", {"target":"https://registrar.example/check?name=absent.com"})
                    ip = worker.open("address", "whois", arguments={"input": "1.1.1.1"})
                    assert "Fixture Network" in repr(ip)
                    invalid = worker.open("invalid-envelope", "whois", arguments={"input": "fake.com"})
                    assert "no matching RDAP record" in invalid["root"]["props"]["markdown"]
                    assert all(action["id"] != "copy" for action in invalid["actions"])
                    assert calls == ["/rdap/dns.json","/rdap/domain/example.com",
                                     "/rdap/dns.json","/rdap/domain/absent.com",
                                     "/rdap/ipv4.json","/rdap/ip/1.1.1.1",
                                     "/rdap/dns.json","/rdap/domain/fake.com"]
            finally:
                server.shutdown()
                thread.join(timeout=5)
    print("Whois Windows JSONL passed for form, domain, IP, copy and registrar handoff")


if __name__ == "__main__":
    main()
