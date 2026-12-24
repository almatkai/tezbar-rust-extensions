"""Drive real simple-reminder binary with synthetic beta.24 host replies, loopback ntfy, and disposable profiles."""
import argparse
from contextlib import contextmanager
import csv
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import importlib.util
import json
import os
from pathlib import Path
import platform
from queue import Empty
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Event, Thread
import time
from uuid import uuid4

ROOT = Path(__file__).resolve().parents[1]
REPO = ROOT.parents[1]
HARNESS = REPO / "rust-ports-wave4/search-reference/tests/test_protocol.py"


def load_wire(bins):
    spec = importlib.util.spec_from_file_location("wire", HARNESS)
    wire = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(wire)
    wire.ROOT = ROOT.parent
    wire.BINS = bins
    return wire


def verify_pins(bins):
    pin = json.loads((ROOT / "source-pin.json").read_text(encoding="utf-8"))
    manifest = json.loads((ROOT / "extension.json").read_text(encoding="utf-8"))
    with (REPO / "rust-ports-wave1/queue.csv").open(encoding="utf-8", newline="") as f:
        queue_rows = {row["storeId"]: row for row in csv.DictReader(f)}
    pq_entries = {
        e["storeId"]: e
        for e in json.loads(
            (REPO / "docs/rust-ports-store/PORTING-QUEUE.json").read_text(encoding="utf-8")
        )["entries"]
    }

    assert pin["queueRow"] == 336
    assert pin["storeId"] == "32870ac8-9e4e-4a64-8a37-71c7d21a7895"
    assert pin["storeUrl"] == "https://www.raycast.com/comoser/simple-reminder"
    assert pin["sourceCommit"] == "9eec094e87a21d26b55df98dc74e7c7ba5a718ce"
    assert pin["sourcePath"] == "extensions/simple-reminder/"
    assert pin["nativeId"] == manifest["id"] == "com.tezbar.native.simple-reminder"
    assert manifest["slug"] == "simple-reminder"
    assert manifest["schemaVersion"] == 3 and manifest["protocolVersion"] == 1
    assert manifest["runtime"] == "rust" and manifest["execution"] == "process"
    assert manifest["platforms"] == ["macOS"]
    assert pin["storeId"] in manifest["replaces"]
    assert (ROOT / manifest["icon"]).is_file()
    assert (ROOT / "licenses/RAYCAST-LICENSE").is_file()
    assert (ROOT / "licenses/UPSTREAM-LICENSE").is_file()
    assert (ROOT / "NOTICE").is_file()
    assert (ROOT / "Cargo.lock").is_file(), "Missing Cargo.lock"

    token_pref = next(
        p for p in manifest.get("preferences", [])
        if p["name"] == "mobileNotificationNtfyServerAccessToken"
    )
    assert token_pref["type"] == "password", f"Expected masked password preference: {token_pref}"

    qr = queue_rows[pin["storeId"]]
    assert int(qr["position"]) == pin["queueRow"]
    assert qr["storeUrl"] == pin["storeUrl"]
    assert qr["sourceCommit"] == pin["sourceCommit"]

    pq = pq_entries[pin["storeId"]]
    assert pq["storeUrl"] == pin["storeUrl"]
    assert pq["sourceCommit"] == pin["sourceCommit"]
    assert pq["sourcePath"] == pin["sourcePath"]

    upstream_dir = REPO / "rust-ports-wave8/notes-and-reminders/upstream/simple-reminder"
    if upstream_dir.is_dir():
        upstream_bytes = (upstream_dir / "package.json").read_bytes()
        upstream = json.loads(upstream_bytes)
        assert hashlib.sha256(upstream_bytes).hexdigest() == pin["sourceManifestSha256"]
        assert [(c["name"], c["mode"]) for c in manifest["commands"]] == [
            (c["name"], c["mode"]) for c in upstream["commands"]
        ]
        assert [p["name"] for p in manifest.get("preferences", [])] == [
            p["name"] for p in upstream.get("preferences", [])
        ]
        for rel, expected_sha in pin["inspectedFiles"].items():
            assert hashlib.sha256((upstream_dir / rel).read_bytes()).hexdigest() == expected_sha

    assert all(
        c["runtime"] == "rust"
        and c["platforms"] == ["macOS"]
        and c["launcher"]["id"] == f"extcmd:raycast.simple-reminder:{c['name']}"
        for c in manifest["commands"]
    )

    suffix = ".exe" if os.name == "nt" else ""
    exe = bins / f"simple-reminder{suffix}"
    assert exe.is_file(), f"Missing binary {exe}"
    info = json.loads(subprocess.check_output([str(exe), "--protocol-info"], text=True, timeout=15))
    assert info["id"] == manifest["id"]
    assert info["version"] == manifest["version"]
    assert info["protocol"] == 1
    if platform.system() == "Darwin":
        assert set(info["commands"]) == set(pin["commands"].keys())
    self_test = subprocess.run([str(exe), "--self-test"], capture_output=True, text=True, timeout=15)
    assert self_test.returncode == 0, self_test.stderr
    return pin


@contextmanager
def ntfy_server(stall=None):
    received = []
    status_holder = [200]

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_POST(self):
            length = int(self.headers.get("Content-Length", "0"))
            body = self.rfile.read(length).decode("utf-8", errors="replace")
            received.append({
                "path": self.path,
                "title": self.headers.get("Title"),
                "auth": self.headers.get("Authorization"),
                "body": body,
            })
            if stall is not None and body == stall[0]:
                stall[1].wait(timeout=15)
            code = status_holder[0]
            self.send_response(code)
            self.end_headers()
            self.wfile.write(b"ok" if code < 400 else b"unauthorized")

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as srv:
        thread = Thread(target=srv.serve_forever, daemon=True)
        thread.start()
        try:
            yield f"http://127.0.0.1:{srv.server_port}", received, status_holder
        finally:
            if stall is not None:
                stall[1].set()
            srv.shutdown()
            thread.join(timeout=5)


def pump_background_frames(proc, timeout_secs, predicate):
    """Answer reverse RPCs emitted by the background scheduler until predicate holds."""
    deadline = time.monotonic() + timeout_secs
    while time.monotonic() < deadline:
        if predicate():
            return True
        remaining = max(0.05, min(0.25, deadline - time.monotonic()))
        try:
            frame = proc.frames.get(timeout=remaining)
        except Empty:
            continue
        if isinstance(frame, Exception):
            raise frame
        if frame.get("type") == "request":
            host_method = frame["method"]
            assert host_method in proc.effects, frame
            proc.calls.append((host_method, frame["params"]))
            result = proc.effects[host_method](frame["params"])
            proc.send({"type": "response", "id": frame["id"], "result": result})
    return predicate()


def run_protocol_checks(wire, temp):
    data = temp / "sr-data"
    confirm_response = 0
    tray_remove_ack = True

    def confirm(params):
        assert params["buttons"] == ["Cancel", "Remove"], params
        return {"response": confirm_response}

    effects = {
        "host.background.retain": lambda params: {"retained": True, "key": params["key"]},
        "host.background.release": lambda params: {"retained": False, "key": params["key"]},
        "host.notifications.show": lambda _: True,
        "host.notifications.remove": lambda _: True,
        "host.clipboard.write": lambda _: True,
        "host.tray.set": lambda _: True,
        "host.tray.remove": lambda _: tray_remove_ack,
        "host.dialog.confirm": confirm,
    }

    if platform.system() != "Darwin":
        with wire.Process("simple-reminder", data, "", effects=effects) as proc:
            proc.open("win", "index", error="requires macOS")
        return "honest macOS-only runtime refusal off macOS"

    with ntfy_server() as (ntfy_url, ntfy_requests, ntfy_status):
        prefs = {
            "mobileNotificationNtfy": True,
            "mobileNotificationNtfyTopic": "tezbar-test",
            "mobileNotificationNtfyServerUrl": ntfy_url,
            "mobileNotificationNtfyServerAccessToken": "tok-123",
        }

        with wire.Process("simple-reminder", data, "", effects=effects) as proc:
            view = proc.open("sr", "index", preferences=prefs)
            assert wire.titles(view) == []

            prefs_file = data / "simple-reminder/preferences.json"
            prefs_text = prefs_file.read_text(encoding="utf-8")
            assert "tok-123" not in prefs_text
            assert "mobileNotificationNtfyServerAccessToken" not in prefs_text

            # Checked relative times, past dates, and timer horizon limits reject cleanly without panicking.
            for bad_input, expected_err in [
                ("call someone", "specify a time"),
                ("in 5 minutes", "what you want"),
                ("call Jane in 0 seconds", "greater than zero"),
                ("call Jane in -5 minutes", "greater than zero"),
                ("call Jane in 999999999999999999 seconds", "maximum supported timer limit"),
                ("call Jane in 999999999 days", "maximum supported timer limit"),
                ("call Jane in 4294967297 months", "maximum supported timer limit"),
                ("call Jane in 500 years", "maximum supported timer limit"),
                ("call Jane on 2020-01-01 at 9am", "in the past"),
                ("call Jane on 2500-01-01 at 9am", "maximum supported timer limit"),
            ]:
                view = proc.search("sr", bad_input)
                proc.act("sr", wire.action(view, "Set Reminder"), error=expected_err)

            # Create future reminder and verify durable host.background.retain (no access token leaked in retain data).
            view = proc.search("sr", "remind me to call Jane tomorrow at 1pm")
            view = proc.act("sr", wire.action(view, "Set Reminder"))
            assert wire.titles(view) == ["call Jane"]
            retain_call = next(p for m, p in reversed(proc.calls) if m == "host.background.retain")
            assert retain_call["key"] == "simple-reminder"
            assert retain_call["durable"] is True
            assert "tok-123" not in json.dumps(retain_call)

            # Schedule a 1-second reminder, dispose the session, and verify the background scheduler delivers while idle!
            view = proc.search("sr", "stretch legs in 1 second")
            view = proc.act("sr", wire.action(view, "Set Reminder"))
            assert set(wire.titles(view)) == {"call Jane", "stretch legs"}
            proc.dispose("sr")

            delivered = pump_background_frames(
                proc,
                5.0,
                lambda: any(
                    m == "host.notifications.show" and p["body"] == "stretch legs"
                    for m, p in proc.calls
                ) and len(ntfy_requests) == 1,
            )
            assert delivered, f"Background scheduler did not deliver in time: {proc.calls}"
            assert ntfy_requests[0]["body"] == "stretch legs"
            assert ntfy_requests[0]["auth"] == "Bearer tok-123"

            # Manual reminderNotifications after background delivery must NOT duplicate!
            notifs_before = sum(1 for m, _ in proc.calls if m == "host.notifications.show")
            notif_res = proc.open("notif", "reminderNotifications", preferences=prefs)
            assert notif_res["mode"] == "no-view" and notif_res["message"] == "No due reminders"
            notifs_after = sum(1 for m, _ in proc.calls if m == "host.notifications.show")
            assert notifs_after == notifs_before
            assert len(ntfy_requests) == 1

            # Create one-shot + daily recurrent reminder for worker restart restore test.
            view2 = proc.open("sr2", "index", preferences=prefs)
            view2 = proc.search("sr2", "hydrate in 60 seconds")
            view2 = proc.act("sr2", wire.action(view2, "Set Reminder"))
            view2 = proc.search("sr2", "daily pill in 60 seconds")
            view2 = proc.act("sr2", wire.action(view2, "Set Reminder"))
            view2 = proc.act("sr2", wire.action(view2, "Set Recurrence: Daily", "daily pill"))

            # Flattened tray menu bar check + background.event clipboard copy
            proc.open("mb", "reminderMenuBar", preferences=prefs)
            tray_call = next(p for m, p in reversed(proc.calls) if m == "host.tray.set")
            assert "hydrate" in tray_call["title"] or "daily pill" in tray_call["title"] or "call Jane" in tray_call["title"]
            assert len(tray_call["items"]) <= 128
            for item in tray_call["items"]:
                assert isinstance(item.get("title"), str)
                if item.get("kind") == "section":
                    assert "items" not in item, f"Nested section must be flattened: {item}"
            copy_item = next(item for item in tray_call["items"] if "call Jane" in item["title"])
            proc.request("background.event", resourceId="simple-reminder", actionId=copy_item["id"])
            assert proc.calls[-1] == ("host.clipboard.write", {"text": "call Jane"})

            # Cancel/Remove confirmation dialog with numeric affirmative
            confirm_response = 0
            assert proc.act("sr2", wire.action(view2, "Delete Reminder", "call Jane"))["mode"] == "unchanged"
            confirm_response = 1
            view2 = proc.act("sr2", wire.action(view2, "Delete Reminder", "call Jane"))
            assert "call Jane" not in wire.titles(view2)

            # An unacknowledged tray removal must be retried while reminders remain.
            tray_remove_ack = False
            proc.request("background.event", resourceId="simple-reminder",
                         actionId="hide-menubar", error="did not acknowledge menu bar removal")
            tray_remove_ack = True
            proc.request("background.event", resourceId="simple-reminder", actionId="hide-menubar")
            assert sum(m == "host.tray.remove" for m, _ in proc.calls) == 2
            retained_data = next(p["data"] for m, p in reversed(proc.calls) if m == "host.background.retain")

        # Backdate hydrate (5s overdue) and daily pill (3 days overdue) in disposable storage.json
        store_path = data / "simple-reminder/storage.json"
        store_json = json.loads(store_path.read_text(encoding="utf-8"))
        now_ms = int(time.time() * 1000)
        for item in store_json["reminders"]:
            if item["topic"] == "hydrate":
                item["timestampMs"] = now_ms - 5_000
            elif item["topic"] == "daily pill":
                item["timestampMs"] = now_ms - 3 * 86_400_000 - 1_000
        store_path.write_text(json.dumps(store_json), encoding="utf-8")

        # Inject a legacy plaintext token into preferences.json and force ntfy 401 after restart
        # to verify scrubbing, session-only token behavior, and background.activate resilience.
        prefs_file = data / "simple-reminder/preferences.json"
        legacy_prefs = json.loads(prefs_file.read_text(encoding="utf-8"))
        legacy_prefs["mobileNotificationNtfyServerAccessToken"] = "legacy-plaintext-tok"
        prefs_file.write_text(json.dumps(legacy_prefs), encoding="utf-8")
        ntfy_status[0] = 401

        # Worker restart 1: background.activate scrubs legacy token, delivers overdue local notifications
        # despite optional ntfy 401 failure, & advances daily pill > now
        with wire.Process("simple-reminder", data, "", effects=effects) as proc2:
            act = proc2.request("background.activate", key="simple-reminder", data=retained_data)
            assert act is True
            assert pump_background_frames(proc2, 5.0, lambda: len(ntfy_requests) == 3)
            shown_bodies = [p["body"] for m, p in proc2.calls if m == "host.notifications.show"]
            assert shown_bodies.count("hydrate") == 1
            assert shown_bodies.count("daily pill") == 1
            assert len(ntfy_requests) == 3
            assert all(req["auth"] is None for req in ntfy_requests[1:])
            scrubbed_text = prefs_file.read_text(encoding="utf-8")
            assert "legacy-plaintext-tok" not in scrubbed_text
            assert "mobileNotificationNtfyServerAccessToken" not in scrubbed_text

        ntfy_status[0] = 200

        # Worker restart 2: background.activate MUST NOT duplicate either reminder
        with wire.Process("simple-reminder", data, "", effects=effects) as proc3:
            proc3.request("background.activate", key="simple-reminder", data=retained_data)
            assert pump_background_frames(proc3, 5.0, lambda: any(
                m == "host.background.retain" for m, _ in proc3.calls
            ))
            assert not any(m == "host.notifications.show" for m, _ in proc3.calls)
            assert len(ntfy_requests) == 3

            # Delete remaining recurring reminder -> durable lease must release cleanly!
            view3 = proc3.open("sr3", "index", preferences=prefs)
            assert wire.titles(view3) == ["daily pill"]
            confirm_response = 1
            view3 = proc3.act("sr3", wire.action(view3, "Delete Reminder", "daily pill"))
            assert wire.titles(view3) == []
            assert ("host.background.release", {"key": "simple-reminder"}) in proc3.calls

    # Keep the first POST open while another action and later scheduler tick complete.
    release_post = Event()
    first, second = "first mobile reminder", "second mobile reminder"
    with ntfy_server(stall=(first, release_post)) as (ntfy_url, requests, _):
        prefs = {
            "mobileNotificationNtfy": True,
            "mobileNotificationNtfyTopic": "tezbar-stall-test",
            "mobileNotificationNtfyServerUrl": ntfy_url,
        }
        with wire.Process("simple-reminder", temp / "ntfy-stall", "", effects=effects) as proc:
            proc.open("stall", "index", preferences=prefs)
            view = proc.search("stall", f"{first} in 1 second")
            proc.act("stall", wire.action(view, "Set Reminder"))
            assert pump_background_frames(proc, 5, lambda: len(requests) == 1)
            assert requests[0]["body"] == first

            deadline = time.monotonic() + 5
            view = proc.search("stall", f"{second} in 1 second")
            view = proc.act("stall", wire.action(view, "Set Reminder"))
            assert wire.titles(view) == [second]
            proc.dispose("stall")
            assert pump_background_frames(proc, deadline - time.monotonic(), lambda: sum(
                m == "host.background.release" for m, _ in proc.calls
            ) == 2), proc.calls
            assert time.monotonic() < deadline, "Local completion waited on the stalled POST"
            assert [p["body"] for m, p in proc.calls if m == "host.notifications.show"] == [
                first, second
            ]
            assert [request["body"] for request in requests] == [first]

            # Both one-shots have completed and the scheduler released its lease.
            release_post.set()
            assert pump_background_frames(proc, 5, lambda: len(requests) == 2)
            assert requests[1]["body"] == second

    # A corrupt store at restore time must not cause release or a failed activation.
    broken_data = temp / "corrupt-restore"
    broken_store = broken_data / "simple-reminder/storage.json"
    broken_store.parent.mkdir(parents=True)
    broken_store.write_text("{corrupt", encoding="utf-8")
    attempts = []

    def notify_after_restore(params):
        attempts.append(params["body"])
        return True

    with wire.Process("simple-reminder", broken_data, "", effects={
        **effects, "host.notifications.show": notify_after_restore
    }) as proc:
        activation_id = f"h:{uuid4()}"
        proc.send({"type": "request", "id": activation_id,
                   "method": "background.activate", "params": {
                       "key": "simple-reminder", "data": {}
                   }})
        retain_request = None
        while True:
            frame = proc.frame()
            if frame["type"] == "response":
                assert frame["id"] == activation_id and frame["result"] is True, frame
                break
            assert frame["type"] == "request" and frame["method"] == "host.background.retain", frame
            # Withhold the host RPC reply until the activation response arrives.
            retain_request = frame
        if retain_request is None:
            retain_request = proc.frame()
            assert retain_request["method"] == "host.background.retain", retain_request
        proc.send({"type": "response", "id": retain_request["id"],
                   "result": {"retained": True, "key": "simple-reminder"}})
        assert not pump_background_frames(proc, 0.5, lambda: bool(proc.calls) or bool(attempts))
        assert not proc.calls, proc.calls

        broken_store.write_text(json.dumps({"reminders": [{
            "id": "exhausted-calendar",
            "topic": "calendar edge",
            "timestampMs": -(2 ** 63),
            "frequency": "daily",
        }]}), encoding="utf-8")
        assert pump_background_frames(proc, 20.0, lambda: any(
            m == "host.background.release" for m, _ in proc.calls
        )), proc.calls
        assert attempts == ["calendar edge"], attempts
        assert json.loads(broken_store.read_text(encoding="utf-8"))["reminders"] == []

    return (
        "checked relative/date/timer bounds, background scheduler delivery without manual refresh, "
        "duplicate prevention across manual refresh and worker restarts, overdue restore + recurrence catch-up, "
        "flattened tray + background copy/hide, rejected tray acknowledgement and retry, "
        "Cancel/Remove numeric confirm, durable retain/release, "
        "activation responds before reverse RPC completes, corrupt store retry, "
        "stalled loopback ntfy POST leaves actions, subsequent local delivery and lease release responsive, "
        "unrepresentable recurrence delivered once and retired"
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bins", type=Path)
    parser.add_argument("--report", type=Path)
    args = parser.parse_args()

    bins = args.bins.resolve(strict=True)
    wire = load_wire(bins)
    pin = verify_pins(bins)

    temp_options = {"ignore_cleanup_errors": True} if os.name == "nt" else {}
    with TemporaryDirectory(prefix="simple-reminder-jsonl-", **temp_options) as tmp:
        temp = Path(tmp).resolve()
        summary = run_protocol_checks(wire, temp)

    report = {
        "storeId": pin["storeId"],
        "queueRow": pin["queueRow"],
        "platform": platform.system(),
        "simple-reminder": summary,
    }
    output = json.dumps(report, indent=2)
    if args.report:
        args.report.write_text(output + "\n", encoding="utf-8")
    print(output)


if __name__ == "__main__":
    main()
