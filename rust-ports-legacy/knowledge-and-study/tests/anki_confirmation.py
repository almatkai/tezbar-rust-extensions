"""Exercise Anki's one-use confirmation against a real JSONL worker and loopback."""

import argparse
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import platform
from tempfile import TemporaryDirectory
from threading import Event, Thread
from uuid import uuid4

import services
import wire


def verify_replay(binary, directory):
    profile = "Synthetic profile"
    key = "synthetic-key"
    deck = "Synthetic deck"
    answers = {
        "getActiveProfile": profile,
        "deckNames": [deck],
        "modelNames": ["Basic"],
        "modelFieldNames": ["Front", "Back"],
    }
    accepted = Event()
    release = Event()
    writes = []
    errors = []

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_POST(self):
            try:
                payload = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                assert self.path == "/" and payload["version"] == 6 and payload["key"] == key
                action = payload["action"]
                if action == "addNote":
                    writes.append(payload["params"]["note"])
                    if len(writes) == 1:
                        # Accept the mutation, then close without sending an HTTP response.
                        accepted.set()
                        assert release.wait(timeout=30), "Fixture response gate timed out"
                        return
                    result = 100 + len(writes)
                else:
                    result = answers[action]
                data = json.dumps({"result": result, "error": None}).encode()
                self.send_response(200)
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)
            except Exception as error:
                errors.append(error)

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            prefs = {"port": str(server.server_port), "profile": profile, "apiKey": key,
                     "allow_dup_cards": True, "dup_scope": "collection"}
            with wire.Process(binary, directory / "replay-runtime") as worker:
                def prompt(session):
                    view = worker.open(session, "addCard", preferences=prefs)
                    form = worker.act(session, wire.action(view, "Continue"), deck=deck, model="Basic")
                    review = worker.act(session, wire.action(form, "Review Changes"),
                                        **{"field-0": "Synthetic front", "field-1": "Synthetic back"})
                    return wire.action(review, "Confirm Add Card")

                def start_confirmation():
                    request_id = f"h:{uuid4()}"
                    worker.send({"type": "request", "id": request_id, "method": "session.call", "params": {
                        "sessionId": "original", "operation": "extension:invoke-action",
                        "payload": {"actionId": action},
                    }})
                    return request_id

                action = prompt("original")
                other_action = prompt("other")
                assert not writes
                request_id = start_confirmation()
                assert accepted.wait(timeout=4), "AnkiConnect never received the confirmed write"
                before_replay = len(writes)
                worker.send({"type": "cancel", "requestId": request_id})
                cancellation = worker.frame()
                assert cancellation["type"] == "response" and cancellation["id"] == request_id
                assert cancellation["error"]["message"] == "Operation cancelled", cancellation
                # Replay while the accepted request is still waiting at the fixture.
                replay_id = start_confirmation()
                replay = worker.frame()
                assert replay["type"] == "response" and replay["id"] == replay_id, replay
                after_replay = len(writes)
                assert before_replay == after_replay == 1, f"AnkiConnect accepted {after_replay} writes after replay"
                assert "confirmation has expired" in replay.get("error", {}).get("message", ""), replay
                worker.act("other", action, error="expired")
                release.set()
                worker.request("session.dispose", sessionId="original")
                reopened_action = prompt("original")
                worker.act("original", action, error="expired")
                assert len(writes) == 1, writes
                for session, fresh in [("original", reopened_action), ("other", other_action)]:
                    result = worker.act(session, fresh)
                    assert result["effects"][0]["style"] == "success", result
                    worker.act(session, fresh, error="expired")
        finally:
            release.set()
            server.shutdown()
            thread.join(timeout=5)

    assert not errors, errors
    assert writes == [{
        "deckName": deck,
        "modelName": "Basic",
        "fields": {"Front": "Synthetic front", "Back": "Synthetic back"},
        "tags": [],
        "options": {"allowDuplicate": True, "duplicateScope": "collection"},
    }] * 3, writes
    return {
        "acceptedWritesBeforeReplay": before_replay,
        "acceptedWritesAfterReplay": after_replay,
        "acceptedWritesAfterFreshConfirmations": len(writes),
        "firstHttpResponseSent": False,
        "cancelledJsonlResponse": cancellation["error"]["message"],
        "sameSessionReplay": "rejected",
        "crossSessionReplay": "rejected",
        "reopenedSessionReplay": "rejected",
        "duplicateOptions": writes[0]["options"],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--variant", required=True, choices=["fixture", "production"])
    parser.add_argument("--receipt", type=Path, required=True)
    args = parser.parse_args()
    assert platform.machine() == "arm64"
    binary = args.binary.resolve()
    with TemporaryDirectory(prefix="tezbar-anki-confirmation-") as folder:
        directory = Path(folder)
        replay = verify_replay(binary, directory)
        smoke = services.anki(binary, directory, args.variant == "fixture")
    receipt = {
        "row": 324,
        "status": "passed",
        "architecture": platform.machine(),
        "variant": args.variant,
        "executableSha256": sha256(binary.read_bytes()).hexdigest(),
        "replay": replay,
        "checks": smoke,
    }
    args.receipt.write_text(json.dumps(receipt, indent=2) + "\n", encoding="utf-8")
    print(f"Anki {args.variant} confirmation replay and smoke tests passed")


if __name__ == "__main__":
    main()
