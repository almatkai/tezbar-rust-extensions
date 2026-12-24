"""Exercise the eight pinned commands with synthetic accounts and loopback HTTP."""
import argparse
import base64
import copy
import csv
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Thread
from urllib.parse import parse_qs, urlsplit

import wire

GIST, CAL, WOLFRAM = "github-gist", "cal-com-share-meeting-links", "wolfram-alpha"
TOKEN = "fixture-token"
PNG = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jP1sAAAAASUVORK5CYII=")
GIST_ID = "abcdef12345"
EVENT = {"id": 21, "title": "Demo", "slug": "demo", "lengthInMinutes": 30,
         "bookingUrl": "https://cal.com/alex/demo", "ownerId": 11, "description": "Meet for a demo"}
BOOKING = {"id": 31, "uid": "booking-31", "title": "Intro", "status": "accepted",
           "start": "2090-01-01T09:00:00Z", "end": "2090-01-01T10:00:00Z",
           "hosts": [{"id": 11}], "attendees": [{"name": "Tester"}]}
SCHEDULE = {"id": 41, "ownerId": 11, "name": "Work Week", "timeZone": "UTC", "isDefault": False,
            "availability": [{"days": ["Monday", "Tuesday"], "startTime": "09:00", "endTime": "17:00"}],
            "overrides": [{"date": "2090-02-10", "startTime": "10:00", "endTime": "12:00"}]}
OOO = {"id": 51, "uuid": "ooo-51", "userId": 11, "start": "2090-02-01T00:00:00Z",
       "end": "2090-02-03T00:00:00Z", "reason": "vacation", "notes": "Fixture vacation", "toUserId": None}


class Api:
    def __init__(self):
        self.calls, self.errors = [], []
        self.account_changed = False
        self.event = copy.deepcopy(EVENT)
        self.schedule = copy.deepcopy(SCHEDULE)
        self.ooo = copy.deepcopy(OOO)
        self.gist = {"id": GIST_ID, "owner": {"id": 11, "login": "alex"}, "public": False,
                     "description": "Sample gist", "html_url": f"https://gist.github.com/alex/{GIST_ID}",
                     "updated_at": "2090-01-01", "history": [{"version": "one"}],
                     "files": {"hello.txt": {"content": "Hello fixture", "truncated": False}}}

    @property
    def writes(self):
        return [call for call in self.calls if call["method"] != "GET"]

    def __enter__(self):
        fixture = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def handle_request(self):
                parsed = urlsplit(self.path)
                headers = self.headers
                data = headers.get("Content-Length")
                body = json.loads(self.rfile.read(int(data))) if data else None
                query = parse_qs(parsed.query)
                call = dict(method=self.command, path=parsed.path, query=query, body=body,
                            version=headers.get("cal-api-version", ""))
                fixture.calls.append(call)
                try:
                    status, media, payload = fixture.response(call, headers)
                except (AssertionError, KeyError) as error:
                    fixture.errors.append(str(error) or repr(call))
                    status, media, payload = 400, "application/json", {"error": "unexpected fixture request"}
                self.send_response(status)
                self.send_header("Content-Type", media)
                if status == 302:
                    self.send_header("Location", "/redirect-trap")
                self.end_headers()
                self.wfile.write(payload if isinstance(payload, bytes) else json.dumps(payload).encode())

            do_GET = do_POST = do_PATCH = do_DELETE = do_PUT = handle_request

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.thread = Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.origin = f"http://127.0.0.1:{self.server.server_port}"
        return self

    def __exit__(self, exc_type, *_):
        self.server.shutdown()
        self.thread.join(timeout=5)
        self.server.server_close()
        if exc_type is None:
            assert not self.errors, self.errors

    def response(self, call, headers):
        method, path, query, body, version = (call[k] for k in ("method","path","query","body","version"))
        if path == "/v1/simple":
            assert query["appid"] == ["fixture-appid"] and not headers.get("Authorization")
            assert query["width"] == ["948"]
            if query["i"] == ["redirect"]:
                return 302, "text/plain", b""
            return 200, "image/png", PNG
        auth = headers.get("Authorization")
        assert auth in {"Bearer fixture-token", "Bearer fixture-other"}
        other = auth.endswith("other") or self.account_changed
        account = {"id": 12 if other else 11, "login": "other" if other else "alex"}
        if not path.startswith("/v2/"):
            assert headers["X-GitHub-Api-Version"] == "2022-11-28"
            if path == "/user":
                return 200, "application/json", account
            if method == "GET":
                if path == f"/gists/{GIST_ID}":
                    return 200, "application/json", self.gist
                assert path in ("/gists", "/gists/starred", "/gists/public")
                return 200, "application/json", [self.gist]
            if method == "POST":
                assert path == "/gists" and body["files"]["new.txt"]["content"] == "Selection fallback"
                return 201, "application/json", self.gist
            if method == "PATCH":
                assert path == f"/gists/{GIST_ID}" and body["files"]["hello.txt"]["filename"] == "updated.txt"
                return 200, "application/json", self.gist
            assert path == f"/gists/{GIST_ID}/star" or (method == "DELETE" and path == f"/gists/{GIST_ID}")
            return 204, "application/json", b""
        if path == "/v2/me":
            result = {"id": account["id"], "username": account["login"]}
        elif path == "/v2/event-types":
            assert method == "GET" and version == "2024-06-14"
            result = [self.event]
        elif path == "/v2/event-types/21/private-links":
            assert method == "POST" and version == "2024-09-04" and body == {"maxUsageCount": 1}
            result = {"eventTypeId": 21, "bookingUrl": "https://cal.com/d/fixture-private"}
        elif path.startswith("/v2/bookings"):
            assert version == "2026-02-25"
            result = copy.deepcopy(BOOKING)
            if query.get("status") == ["unconfirmed"]:
                self.pending = True
            elif path == "/v2/bookings":
                self.pending = False
            if self.pending:
                result["status"] = "pending"
            if path == "/v2/bookings":
                result = [result]
            elif method == "POST":
                assert path in [f"/v2/bookings/booking-31/{op}" for op in
                                ("confirm", "decline", "request-reschedule", "cancel")]
        elif path.startswith("/v2/schedules"):
            assert version == "2024-06-11"
            if method == "PATCH":
                assert path == "/v2/schedules/41"
                self.schedule.update(body)
            result = [self.schedule] if path == "/v2/schedules" else self.schedule
        elif path == "/v2/teams":
            assert version == "2024-08-13"
            result = [{"id": 71, "name": "Demo Team"}]
        elif path == "/v2/teams/71/memberships":
            assert version == "2024-08-13"
            result = [{"userId": 72, "user": {"email": "member@example.test"}}]
        elif path.startswith("/v2/me/ooo"):
            assert version == "2024-06-14"
            if method == "GET":
                result = [self.ooo]
            elif method == "POST":
                assert body["end"] > body["start"] and body["toUserId"] == 72
                result = self.ooo
            elif method == "PATCH":
                assert path == "/v2/me/ooo/51"
                self.ooo.update(body)
                result = self.ooo
            else:
                assert method == "DELETE" and path == "/v2/me/ooo/51"
                return 204, "application/json", b""
        else:
            raise AssertionError(f"Unexpected request {method} {path}")
        return 200, "application/json", {"status": "success", "data": result}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--queue", type=Path, required=True)
    parser.add_argument("--binaries", type=Path, default=wire.BINS)
    parser.add_argument("--receipt", type=Path, default=wire.ROOT / "evidence/fixture.json")
    args = parser.parse_args()
    wire.BINS = args.binaries.resolve()
    with args.queue.open(encoding="utf-8-sig", newline="") as handle:
        queue_rows = {int(row["position"]): set(row.values()) for row in csv.DictReader(handle)}
    commands = {}
    for slug in (WOLFRAM, CAL, GIST):
        pkg = wire.ROOT / slug
        pin = json.loads((pkg / "source-pin.json").read_bytes())
        info = wire.manifest(slug)
        assert {pin["storeId"], pin["storeUrl"], pin["sourceCommit"]} <= queue_rows[pin["waveRow"]]
        assert pin["storeId"] in info["replaces"] and pin["nativeId"] == info["id"]
        source = pkg / "reference/package.json"
        for path, key in [(source, "sourceManifestSha256"), (pkg / info["icon"], "iconSha256"),
                          (pkg / "licenses/RAYCAST-LICENSE", "licenseSha256")]:
            assert hashlib.sha256(path.read_bytes()).hexdigest() == pin[key], path
        reference = json.loads(source.read_bytes())
        modes = {cmd["name"]: cmd["mode"] for cmd in info["commands"]}
        assert modes == pin["ordinaryModes"] == {cmd["name"]: cmd["mode"] for cmd in reference["commands"]}
        commands[slug] = list(modes)
    confirm = {"response": 1}
    copied = []
    effects = {"host.dialog.confirm": lambda p: confirm.copy(),
               "host.clipboard.write": lambda p: copied.append(p["text"]) or True,
               "host.clipboard.pasteText": lambda p: copied.append(p["text"]) or True,
               "host.selection.read": lambda p: "",
               "host.clipboard.read": lambda p: {"text": "Selection fallback"},
               "host.settings.open": lambda p: True,
               "host.shell.open": lambda p: True}
    prefs = {"token": TOKEN}
    with Api() as api, TemporaryDirectory(prefix="tezbar-public-productivity-") as temp:
        root = Path(temp)

        def act(proc, session, view, title, **values):
            action_id = wire.action(view, title)
            if values and view["root"]["type"] == "Form":
                metadata = next(action for action in view["actions"] if action["id"] == action_id)
                assert metadata.get("kind") == "submit-form", metadata
            return proc.act(session, action_id, **values)

        def one_use(proc, session, review, title, expected, **extra):
            ident = wire.action(review, title)
            before = len(api.writes)
            result = proc.act(session, ident, **extra)
            assert len(api.writes) == before + 1 and api.writes[-1]["path"] == expected, result
            proc.act(session, ident, error="expired")
            assert len(api.writes) == before + 1
            return result

        with wire.Process(WOLFRAM, root / "wolfram", api.origin, effects) as worker:
            v = worker.open("wolfram", "index")
            assert "App ID" in str(act(worker, "wolfram", v, "Query", query="2+2"))
            v = worker.open("wolfram-image", "index", preferences={"appId": "fixture-appid", "units": "imperial"})
            result = act(worker, "wolfram-image", v, "Query", query="convert 3 m + 4 m")
            assert base64.b64encode(PNG).decode() in str(result), result
            assert api.calls[-1]["query"]["units"] == ["imperial"]
            assert api.calls[-1]["query"]["i"] == ["convert 3 m + 4 m"]
            v = act(worker, "wolfram-image", result, "Edit Query")
            result = act(worker, "wolfram-image", v, "Query", query="redirect")
            assert "HTTP 302" in str(result) and api.calls[-1]["path"] == "/v1/simple"

        with wire.Process(GIST, root / "gist", api.origin, effects) as worker:
            v = worker.open("gists", "search-gists", preferences=prefs)
            assert "hello.txt" in wire.titles(v)
            assert not wire.titles(worker.search("gists", "not present"))
            v = worker.search("gists", "hello")
            v = act(worker, "gists", v, "Filter Gists", value="starred")
            assert api.calls[-1]["path"] == "/gists/starred"
            f = act(worker, "gists", v, "View File")
            assert "Hello fixture" in str(f)
            act(worker, "gists", f, "Copy File")
            assert copied[-1] == "Hello fixture"
            review = act(worker, "gists", f, "Unstar Gist")
            v = one_use(worker, "gists", review, "Unstar Gist", f"/gists/{GIST_ID}/star")
            f = act(worker, "gists", v, "View File")
            form = act(worker, "gists", f, "Edit File")
            review = act(worker, "gists", form, "Review Gist", filename1="updated.txt", content1="New content")
            v = one_use(worker, "gists", review, "Update Gist", f"/gists/{GIST_ID}")
            f = act(worker, "gists", v, "View File")
            review = act(worker, "gists", f, "Delete Gist")
            before = len(api.writes)
            api.gist["history"][0]["version"] = "changed-after-review"
            out = act(worker, "gists", review, "Delete Gist")
            assert "gist changed" in str(out) and len(api.writes) == before
            v = worker.open("gists-new", "search-gists", preferences=prefs)
            f = act(worker, "gists-new", v, "View File")
            review = act(worker, "gists-new", f, "Delete Gist")
            one_use(worker, "gists-new", review, "Delete Gist", f"/gists/{GIST_ID}")

            form = worker.open("create", "create-gist", preferences=prefs)
            assert "Selection fallback" in str(form)
            values = {"filename1": "new.txt", "content1": "Selection fallback", "visibility": "secret"}
            review = act(worker, "create", form, "Review Gist", **values)
            before = len(api.writes)
            confirm["response"] = 0
            form = act(worker, "create", review, "Create Gist")
            assert len(api.writes) == before and "Canceled" in str(form)
            worker.act("create", wire.action(review, "Create Gist"), error="expired")
            confirm["response"] = 1
            review = act(worker, "create", form, "Review Gist", **values)
            api.account_changed = True
            out = act(worker, "create", review, "Create Gist")
            assert "account changed" in str(out) and len(api.writes) == before
            api.account_changed = False
            form = worker.open("create-again", "create-gist", preferences=prefs)
            review = act(worker, "create-again", form, "Review Gist", **values)
            one_use(worker, "create-again", review, "Create Gist", "/gists", visibility="public")
            assert api.writes[-1]["body"]["public"] is False

        with wire.Process(CAL, root / "cal", api.origin, effects) as worker:
            v = worker.open("links", "index", preferences=prefs)
            act(worker, "links", v, "Copy Meeting URL")
            assert copied[-1] == EVENT["bookingUrl"]
            review = act(worker, "links", v, "Generate and Copy Private Link")
            api.event["title"] = "Changed"
            before = len(api.writes)
            result = act(worker, "links", review, "Generate Private Link")
            assert "target changed" in str(result) and len(api.writes) == before
            api.event = copy.deepcopy(EVENT)
            v = worker.open("links-2", "index", preferences=prefs)
            review = act(worker, "links-2", v, "Generate and Copy Private Link")
            one_use(worker, "links-2", review, "Generate Private Link", "/v2/event-types/21/private-links")
            assert copied[-1] == "https://cal.com/d/fixture-private/demo"

            v = worker.open("book", "view-bookings", preferences=prefs)
            v = act(worker, "book", v, "Booking Status", value="unconfirmed")
            assert api.calls[-1]["query"]["status"] == ["unconfirmed"]
            review = act(worker, "book", v, "Accept")
            v = one_use(worker, "book", review, "Accept Booking", "/v2/bookings/booking-31/confirm")
            for action, review_title, endpoint, data in [
                ("Decline", "Decline Booking", "decline", {"reason": "Test reason"}),
                ("Request Reschedule", "Request Reschedule", "request-reschedule", {"rescheduleReason": "Test reason"}),
                ("Cancel Booking", "Cancel Booking", "cancel", {"cancellationReason": "Test reason"}),
            ]:
                form = act(worker, "book", v, action)
                review = act(worker, "book", form, "Review Booking Change", reason="Test reason")
                v = one_use(worker, "book", review, review_title, f"/v2/bookings/booking-31/{endpoint}")
                assert api.writes[-1]["body"] == data
            v = act(worker, "book", v, "Booking Status", value="past")
            assert api.calls[-1]["query"]["status"] == ["past"] and "Cancel Booking" not in str(v)

            v = worker.open("schedule", "view-availability", preferences=prefs)
            review = act(worker, "schedule", v, "Set as Default")
            v = one_use(worker, "schedule", review, "Update Schedule", "/v2/schedules/41")
            assert api.schedule["isDefault"]
            for action, values in [
                ("Rename Schedule", {"name": "New Schedule"}),
                ("Edit Timezone", {"timeZone": "America/New_York"}),
                ("Edit Monday Hours", {"hours": "08:00-12:00, 13:00-16:00"}),
                ("Add Date Override", {"date": "2090-03-01", "hours": ""}),
            ]:
                detail = act(worker, "schedule", v, "View Schedule")
                form = act(worker, "schedule", detail, action)
                review = act(worker, "schedule", form, "Review Schedule Change", **values)
                v = one_use(worker, "schedule", review, "Update Schedule", "/v2/schedules/41")
            assert {"days": ["Tuesday"], "startTime": "09:00", "endTime": "17:00"} in api.schedule["availability"]
            assert len(api.schedule["overrides"]) == 2
            detail = act(worker, "schedule", v, "View Schedule")
            review = act(worker, "schedule", detail, "Remove Override for 2090-03-01")
            one_use(worker, "schedule", review, "Update Schedule", "/v2/schedules/41")
            assert len(api.schedule["overrides"]) == 1

            v = worker.open("ooo", "out-of-office", preferences=prefs)
            form = act(worker, "ooo", v, "Edit Out of Office")
            review = act(worker, "ooo", form, "Review Out of Office", start="2090-02-01",
                         end="2090-02-04", reason="travel", notes="Edited", toUserId="72")
            v = one_use(worker, "ooo", review, "Update Out of Office", "/v2/me/ooo/51")
            assert api.ooo["end"] == "2090-02-05T00:00:00.000Z"
            review = act(worker, "ooo", v, "Delete Out of Office")
            one_use(worker, "ooo", review, "Delete Out of Office", "/v2/me/ooo/51")

            form = worker.open("draft", "create-out-of-office", preferences=prefs)
            values = dict(start="2090-04-01", end="2090-04-01", reason="sick", notes="Draft survives", toUserId="72")
            before = len(api.writes)
            act(worker, "draft", form, "Save Draft on This Device", **values)
            assert len(api.writes) == before

        with wire.Process(CAL, root / "cal", api.origin, effects) as worker:
            other = worker.open("other", "create-out-of-office", preferences={"token": "fixture-other"})
            assert "Draft survives" not in str(other)
            eu = worker.open("eu", "create-out-of-office", preferences={"token": TOKEN, "region": "eu"})
            assert "Draft survives" not in str(eu)
            form = worker.open("draft-restart", "create-out-of-office", preferences=prefs)
            assert "Draft survives" in str(form)
            review = act(worker, "draft-restart", form, "Review Out of Office", **values)
            assert "member@example.test" in review["root"]["props"]["markdown"].replace("\\", "")
            one_use(worker, "draft-restart", review, "Create Out of Office", "/v2/me/ooo")
            assert api.writes[-1]["body"]["end"] == "2090-04-02T00:00:00.000Z"
            assert not (root / "cal" / "ooo-global-11.json").exists()

        receipt = {"platform": wire.TARGET, "passed": commands, "syntheticWriteCount": len(api.writes),
                   "binaries": {slug: hashlib.sha256((wire.BINS / slug).read_bytes()).hexdigest() for slug in commands},
                   "scope": "Loopback HTTP with synthetic credentials and host effects, exact source pins, target changes, cancellation and replay"}
    args.receipt.parent.mkdir(parents=True, exist_ok=True)
    args.receipt.write_text(json.dumps(receipt, indent=2) + "\n")
    print(f"Passed {sum(map(len, commands.values()))} pinned commands and {receipt['syntheticWriteCount']} synthetic writes")


if __name__ == "__main__":
    main()
