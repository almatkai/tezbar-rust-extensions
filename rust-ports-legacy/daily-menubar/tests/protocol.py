"""Use Apple Silicon fixture binaries with a JSONL host and disposable data directories."""

import argparse
import csv
import hashlib
import json
import os
import platform
import struct
import subprocess
import time
from datetime import datetime, timedelta, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from queue import Queue
from tempfile import TemporaryDirectory
from threading import Event, Thread
from urllib.parse import parse_qs, urlsplit
from uuid import uuid4

ROOT = Path(__file__).resolve().parents[1]
SLUGS = ("flow", "menubar-weather", "menubar-calendar")


class Worker:
    def __init__(self, bins, slug, data, trace, env=None, effects=None):
        self.slug = slug
        self.package = ROOT / slug
        self.manifest = load(self.package / "extension.json")
        self.frames = Queue()
        self.effects = effects or {}
        self.trace = trace
        self.data = data
        data.mkdir(exist_ok=True)
        self.calls = []
        self.pipe = subprocess.Popen(
            [bins / slug],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            env=dict(os.environ, HOME=str(data), TMPDIR=str(data), **(env or {})),
        )
        self.reader = Thread(target=self.read, daemon=True)
        self.reader.start()

    def read(self):
        try:
            for line in self.pipe.stdout:
                self.frames.put(json.loads(line))
        except Exception as error:
            self.frames.put(error)
        finally:
            self.frames.put(EOFError(self.slug))

    def record(self, direction, frame):
        self.trace.write(json.dumps({"port": self.slug, "direction": direction, "frame": frame}) + "\n")
        self.trace.flush()

    def send(self, frame):
        self.record("to-extension", frame)
        self.pipe.stdin.write(json.dumps(frame) + "\n")
        self.pipe.stdin.flush()

    def receive(self, timeout=25):
        frame = self.frames.get(timeout=timeout)
        if isinstance(frame, Exception):
            raise frame
        self.record("from-extension", frame)
        return frame

    def service(self, frame):
        assert frame["type"] == "request", frame
        name = frame["method"]
        assert name in self.manifest["capabilities"], frame
        self.calls.append((name, frame["params"]))
        try:
            result = self.effects.get(name, lambda _: True)(frame["params"])
            reply = {"result": result}
        except ValueError as err:
            reply = {"error": {"code": "host-error", "message": str(err)}}
        self.send({"type": "response", "id": frame["id"], **reply})

    def request(self, method, error=None, **params):
        request = f"h:{uuid4()}"
        self.send({"type": "request", "id": request, "method": method, "params": params})
        while True:
            frame = self.receive()
            if frame["type"] == "request":
                self.service(frame)
            elif frame["type"] == "response":
                assert frame["id"] == request, frame
                if error:
                    assert error in frame["error"]["message"], frame
                    return
                assert "error" not in frame, frame
                return frame["result"]
            else:
                assert frame["type"] in ("event", "cancel"), frame

    def wait_tray(self, predicate, prior=0, timeout=25):
        deadline = time.monotonic() + timeout
        while True:
            for method, params in self.calls[prior:]:
                if method == "host.tray.set" and predicate(params):
                    return params
            frame = self.receive(max(0.1, deadline - time.monotonic()))
            assert time.monotonic() <= deadline
            if frame["type"] == "request":
                self.service(frame)
            else:
                assert frame["type"] in ("event", "cancel"), frame

    def open(self, session, command, prefs=None, args=None, error=None):
        return self.request("session.open", error=error, sessionId=session, commandName=command,
                            preferences=prefs or {}, argumentValues=args or {}, launchContext={})

    def call(self, session, operation, **payload):
        return self.request("session.call", sessionId=session, operation=f"extension:{operation}", payload=payload)

    def click(self, tray, title, error=None):
        item = next(item for item in menu_items(tray) if item["title"] == title)
        self.request("background.event", resourceId=self.slug, actionId=item["id"], error=error)

    def __enter__(self):
        try:
            hello = self.receive()
            assert (hello["type"], hello["protocol"], hello["id"]) == ("hello", 1, self.manifest["id"])
            assert self.request(
                "initialize", protocol=1, extensionId=hello["id"], packageDir=str(self.package),
                dataDir=str(self.data), tempDir=str(self.data), platform="aarch64-apple-darwin",
                reason="command", grantedCapabilities=self.manifest["capabilities"],
            )["ready"]
            return self
        except BaseException:
            self.__exit__(True, None, None)
            raise

    def __exit__(self, error, *_):
        try:
            if not error:
                self.request("shutdown")
                assert self.pipe.wait(timeout=10) == 0
        finally:
            if self.pipe.poll() is None:
                self.pipe.kill()
                self.pipe.wait(timeout=5)
            self.reader.join(timeout=5)
            self.pipe.stdin.close()
            self.pipe.stdout.close()


def load(path):
    return json.loads(path.read_text(encoding="utf-8"))


def menu_items(value):
    for item in value["items"]:
        yield item
        if "items" in item:
            yield from menu_items(item)


def menu_titles(value):
    return [item["title"] for item in menu_items(value)]


def nodes(root, kind):
    if root["type"] == kind:
        yield root["props"]
    for child in root.get("children", []):
        yield from nodes(child, kind)


def pins(queue):
    with queue.open(encoding="utf-8", newline="") as stream:
        positions = {int(row["position"]): row for row in csv.DictReader(stream)}
    for slug, pin in load(ROOT / "source-pins.json")["sources"].items():
        queue_row = positions[pin["queuePosition"]]
        for field in ("sourceCommit", "storeId", "storeUrl"):
            assert pin[field] == queue_row[field]
        manifest = load(ROOT / slug / "extension.json")
        assert manifest["id"] == pin["nativeId"] == f"com.tezbar.native.{slug}"
        assert queue_row["storeId"] in manifest["replaces"]
        original = ROOT / "upstream" / slug
        spec = load(original / "package.json")
        assert (ROOT / slug / manifest["icon"]).read_bytes() == (original / "assets" / spec["icon"]).read_bytes()
        assert (ROOT / slug / "licenses/RAYCAST-LICENSE").read_bytes() == (original / "RAYCAST-LICENSE").read_bytes()
        if slug == "menubar-calendar":
            for name in ["calendar-menubar-icon.png", *(f"day-icon/day-{day}.png" for day in range(1, 32))]:
                resource = (ROOT / slug / "resources" / name).read_bytes()
                upstream = (original / "assets" / name).read_bytes()
                assert resource[:8] == b"\x89PNG\r\n\x1a\n"
                width, height = struct.unpack(">II", resource[16:24])
                assert max(width, height) <= 512
                if max(struct.unpack(">II", upstream[16:24])) <= 512:
                    assert resource == upstream
        assert pin["sourceCommit"] in (ROOT / slug / "NOTICE").read_text(encoding="utf-8")
        for path, expected in pin["inspectedFiles"].items():
            assert hashlib.sha256((original / path).read_bytes()).hexdigest() == expected, path
        commands = manifest["commands"]
        assert [(c["name"], c["mode"]) for c in commands] == [(c["name"], c["mode"]) for c in spec["commands"]]
        for native, upstream in zip(commands, spec["commands"]):
            assert native.get("arguments") == upstream.get("arguments")
            assert native.get("preferences") == upstream.get("preferences")
            assert native["launcher"]["id"] == f"extcmd:raycast.{slug}:{native['name']}"
        assert manifest["preferences"] == spec.get("preferences", [])


def test_flow(bins, tmp, trace):
    automation = tmp / "osascript-fixture"
    log = tmp / "flow-automation.jsonl"
    phase = tmp / "flow-phase.txt"
    mutations = tmp / "flow-mutations.jsonl"
    phase.write_text("Flow")
    automation.write_text(
        "#!/usr/bin/python3\n"
        "import json, os, pathlib, sys\n"
        "with open(os.environ['FLOW_LOG'], 'a') as log:\n"
        "    log.write(json.dumps(sys.argv[1:]) + '\\n')\n"
        "script = sys.argv[2].splitlines()[3:-3]\n"
        "phase = pathlib.Path(os.environ['FLOW_PHASE']).read_text()\n"
        "if script == ['return getPhase']:\n"
        "    print(phase)\n"
        "    sys.exit(0)\n"
        "if script[0] == 'considering case':\n"
        "    assert script[1].startswith('if (getPhase) is not (item 1 of argv) then error ')\n"
        "    assert script[2] == 'end considering'\n"
        "    if phase != sys.argv[4]:\n"
        "        sys.exit('Flow timer phase changed. Retry this command.')\n"
        "    script = script[3:]\n"
        "with open(os.environ['FLOW_MUTATIONS'], 'a') as log:\n"
        "    log.write(json.dumps(script) + '\\n')\n"
    )
    automation.chmod(0o700)
    state = {"apps": [{"bundleId": "design.yugen.Flow"}], "confirm": True, "transition": None}
    env = {"TEZBAR_FLOW_FIXTURE": str(automation), "FLOW_LOG": str(log), "FLOW_PHASE": str(phase),
           "FLOW_MUTATIONS": str(mutations)}

    def confirm_flow(_):
        if state["transition"]:
            phase.write_text(state["transition"])
        return {"response": int(state["confirm"])}

    effects = {
        "host.apps.list": lambda _: state["apps"],
        "host.dialog.confirm": confirm_flow,
    }
    with Worker(bins, "flow", tmp / "flow", trace, env, effects) as worker:
        titles = [
            ("start-timer", ["setTitle to (item 1 of argv)", "start"], "Launch \"quoted\" \\ draft"),
            ("set-session-title", ["setTitle to (item 1 of argv)"], ""),
            ("pause-timer", ["stop"], None),
            ("skip-session", ["skip"], None),
            ("hide-timer", ["hide"], None),
            ("show-timer", ["show"], None),
            ("reset-timer", ["reset", "start"], None),
            ("quit-flow", ["quit"], None),
            ("start-previous", ["previous", "start"], None),
            ("start-next-break", ["skip", "start"], None),
            ("start-next-focus", ["skip", "skip", "start"], None),
        ]
        for index, (name, expected, title) in enumerate(titles):
            args = {"title": title} if title is not None else {}
            assert worker.open(f"flow-{index}", name, {"defaultTitle": "Fallback"}, args)["mode"] == "no-view"
            bare = json.loads(log.read_text().splitlines()[-1])
            assert bare[0] == "-e"
            if name.startswith("start-next"):
                begin, guard, end, *commands = bare[1].splitlines()[3:-3]
                assert (begin, end) == ("considering case", "end considering")
                assert guard.startswith("if (getPhase) is not (item 1 of argv) then error ")
                assert bare[2:] == ["--", "Flow"] and commands == expected, bare
            else:
                assert bare[2:] == (["--", title] if title is not None else ["--"]), bare
                assert bare[1].splitlines()[3:-3] == expected, bare
            assert load_last(mutations) == expected
        assert "Fallback" in worker.open("default-title", "start-timer", {"defaultTitle": "Fallback"}, {"title": " "})["message"]
        assert json.loads(log.read_text().splitlines()[-1])[-1] == "Fallback"
        phase.write_text("Long Break")
        state["confirm"] = False
        assert worker.open("cancel-break", "start-next-break")["message"] == "Current session kept"
        assert "getPhase" in json.loads(log.read_text().splitlines()[-1])[1]
        state["confirm"] = True
        for before, after, command in [
            ("Flow", "Break", "start-next-focus"),
            ("Long Break", "Break", "start-next-break"),
        ]:
            phase.write_text(before)
            state["transition"] = after
            previous = mutations.read_bytes()
            worker.open(f"changed-{before}", command, error="Flow timer phase changed")
            assert mutations.read_bytes() == previous
        state["apps"] = []
        worker.open("missing", "start-timer", error="Flow is not installed")
    return {"commands": len(titles), "missingApp": True, "titleFallback": True,
            "phaseAndConfirmation": True, "rejectsPhaseTransitionDuringConfirmation": True}


def test_weather(bins, tmp, trace):
    requested = Queue()
    allow = Event()
    state = {"mode": "ok"}
    weather = {
        "current": {"time": "2026-01-02T09:15", "temperature_2m": 18.5, "apparent_temperature": 17,
                    "relative_humidity_2m": 62, "surface_pressure": 1001, "wind_speed_10m": 3.1,
                    "wind_direction_10m": 45, "weather_code": 2},
        "current_units": {"wind_speed_10m": "m/s"},
        "hourly": {"time": ["2026-01-02T09:00"], "visibility": [15000]},
        "daily": {"time": [f"2026-01-0{i}" for i in range(2, 9)], "weather_code": [2] * 7,
                  "temperature_2m_min": [12] * 7, "temperature_2m_max": [20] * 7,
                  "sunrise": ["2026-01-02T06:04"] * 7, "sunset": ["2026-01-02T18:42"] * 7,
                  "uv_index_max": [6] * 7, "wind_speed_10m_max": [12] * 7, "rain_sum": [1.6] * 7,
                  "wind_direction_10m_dominant": [90] * 7},
        "daily_units": {"rain_sum": "mm"},
    }

    class Forecast(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            request = urlsplit(self.path)
            assert request.path == "/v1/forecast"
            query = parse_qs(request.query)
            requested.put(query)
            if query["latitude"] == ["49"]:
                allow.wait(timeout=10)
            mode = state["mode"]
            body = json.dumps(weather if mode == "ok" else {"invalid": True}).encode()
            self.send_response(503 if mode == "offline" else 200)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            try:
                self.wfile.write(body)
            except (BrokenPipeError, ConnectionResetError):
                pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), Forecast)
    thread = Thread(target=server.serve_forever, daemon=True)
    thread.start()
    env = {"TEZBAR_WEATHER_FIXTURE_ORIGIN": f"http://127.0.0.1:{server.server_port}",
           "TEZBAR_WEATHER_GEOCODE_FIXTURE": json.dumps({"latitude": 45, "longitude": 0, "city": "Synthetic City"})}
    profile = tmp / "weather"
    prefs = {"cityName": "Fixture Address", "latitude": "0", "longitude": "0",
             "iconStyle": "sf-symbols", "tempType": "apparent_temperature", "menuHumidity": True}
    try:
        with Worker(bins, "menubar-weather", profile, trace, env) as worker:
            worker.open("blocked", "menubar-weather", {**prefs, "latitude": "49"})
            worker.wait_tray(lambda menu: any("Updating" in title for title in menu_titles(menu)))
            assert requested.get(timeout=4)["latitude"] == ["49"]
            start = time.monotonic()
            worker.open("turned-over", "menubar-weather", prefs)
            assert time.monotonic() - start < 3
            tray = worker.wait_tray(lambda menu: menu["title"].startswith("17°C"))
            assert tray["title"] == "17°C | 62%" and tray["icon"].endswith("cloud.sun.png")
            assert "7-day Forecast" in menu_titles(tray) and "Visibility · 15000 m" in menu_titles(tray)
            query = requested.get(timeout=4)
            assert query["latitude"] == ["0"] and query["longitude"] == ["0"]
            assert query["timezone"] == ["auto"] and query["forecast_days"] == ["7"]
            allow.set()
            worker.click(tray, "Settings\u2026")
            assert worker.calls[-1] == ("host.settings.open", {"section": "extensions"})
            worker.click(tray, "Conditions · Partly cloudy")
            assert worker.calls[-1] == ("host.clipboard.write", {"text": "Partly cloudy"})
            worker.open("geocoded", "menubar-weather", {"cityName": "Fixture Address"})
            worker.wait_tray(lambda menu: any("Synthetic City" in title for title in menu_titles(menu)))
            assert requested.get(timeout=4)["latitude"] == ["45"]
            prior = len(worker.calls)
            worker.open("cache", "menubar-weather", prefs)
            worker.wait_tray(lambda menu: menu["title"].startswith("17°C"), prior)
            query = requested.get(timeout=4)
            assert query["latitude"] == ["0"]
            durable = [params for method, params in worker.calls if method == "host.background.retain"][-1]
            assert durable["key"] == "menubar-weather" and durable["durable"] is True
        state["mode"] = "offline"
        fails = [True]
        def tray_effect(_):
            if fails:
                fails.pop()
                raise ValueError("Fixture tray temporarily unavailable")
            return True
        with Worker(bins, "menubar-weather", profile, trace, env, {"host.tray.set": tray_effect}) as worker:
            assert worker.request("background.activate", key=durable["key"], data=durable["data"]) is True
            tray = worker.wait_tray(lambda menu: any("HTTP 503" in title for title in menu_titles(menu)))
            assert "saved forecast" in tray["tooltip"].lower()
            assert tray["title"].startswith("17°C")
            state["mode"] = "malformed"
            prior = len(worker.calls)
            worker.click(tray, "Refresh Weather")
            tray = worker.wait_tray(lambda menu: any("Incomplete weather" in title for title in menu_titles(menu)), prior)
            assert tray["title"].startswith("17°C")
            worker.click(tray, "Remove Menubar Weather")
            assert [method for method, _ in worker.calls[-2:]] == ["host.background.release", "host.tray.remove"]
    finally:
        allow.set()
        server.shutdown()
        server.server_close()
        thread.join(timeout=5)
    return {"loopback": True, "coordinatesAndGeocoding": True, "concurrentRefresh": True,
            "durableOfflineRestore": True, "malformedCacheFallback": True, "transientTrayFailure": True}


def test_calendar(bins, tmp, trace):
    fixture = tmp / "calendar-fixture.json"
    log = tmp / "calendar-mutations.jsonl"
    now = datetime.now().astimezone()
    # Always within today, even when the suite is run shortly before midnight.
    start = min(now + timedelta(minutes=12), now.replace(hour=23, minute=59, second=59))
    data = {
        "eventAccess": "granted", "reminderAccess": "granted",
        "sources": [{"id": "synthetic-calendar", "kind": "calendar", "title": "Fixture Team", "source": "Synthetic"},
                    {"id": "synthetic-list", "kind": "reminders", "title": "Fixture Tasks", "source": "Synthetic"}],
        "events": [{"id": "fixture-event", "sourceId": "synthetic-calendar", "title": "Fixture Planning",
                    "start": int(start.timestamp()), "end": int((start + timedelta(hours=1)).timestamp()),
                    "recurring": True,
                    "url": "https://example.test/synthetic-meeting"}],
        "reminders": [{"id": "fixture-reminder", "sourceId": "synthetic-list", "title": "Fixture Follow-up",
                      "due": int(now.timestamp()), "modifiedAt": "fixture-revision-1", "writable": True}],
    }
    fixture.write_text(json.dumps(data))
    profile = tmp / "calendar"
    env = {"TEZBAR_CALENDAR_FIXTURE": str(fixture), "TEZBAR_CALENDAR_FIXTURE_LOG": str(log)}
    prefs = {"menubarStyle": "dateOnly", "dateFormat": "yyyy-MM-dd", "showEventsInMenubar": "1", "weekStart": "0"}
    effects = {"host.dialog.confirm": lambda _: {"response": 0}}

    def begin_delete(worker, tray):
        item = next(item for item in menu_items(tray) if item["title"] == "Delete Reminder…")
        request = f"h:{uuid4()}"
        worker.send({"type": "request", "id": request, "method": "background.event",
                     "params": {"resourceId": "menubar-calendar", "actionId": item["id"]}})
        while True:
            frame = worker.receive()
            assert frame["type"] == "request", frame
            if frame["method"] == "host.dialog.confirm":
                assert frame["params"]["message"] == "Delete “Fixture Follow-up”?"
                return request, frame["id"]
            worker.service(frame)

    def finish_delete(worker, pending, error=None):
        request, dialog = pending
        worker.send({"type": "response", "id": dialog, "result": {"response": 1}})
        while True:
            frame = worker.receive()
            if frame["type"] == "request":
                worker.service(frame)
            else:
                assert frame["type"] == "response" and frame["id"] == request, frame
                if error:
                    assert error in frame["error"]["message"], frame
                else:
                    assert frame["result"]["ok"] is True, frame
                return

    with Worker(bins, "menubar-calendar", profile, trace, env, effects) as worker:
        worker.open("agenda", "index", prefs)
        tray = worker.wait_tray(lambda menu: any("Fixture Follow-up" in title for title in menu_titles(menu)))
        assert "Su Mo Tu We Th Fr Sa" in " ".join(menu_titles(tray))
        assert "Fixture Planning" in " ".join(menu_titles(tray))
        assert next(i for i in menu_items(tray) if i["title"] == "Calendar List")["commandName"] == "index2"
        worker.click(tray, "Open Link")
        assert worker.calls[-1] == ("host.shell.open", {"target": "https://example.test/synthetic-meeting"})
        worker.click(tray, "Open in Calendar")
        stamp = start.astimezone(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
        assert worker.calls[-1] == ("host.shell.open", {"target": f"ical://ekevent/{stamp}/fixture-event?method=show&options=more"})
        worker.click(tray, "Open in Reminders")
        assert worker.calls[-1] == ("host.shell.open", {"target": "x-apple-reminderkit://REMCDReminder/fixture-reminder"})
        worker.click(tray, "Settings…")
        assert worker.calls[-1] == ("host.settings.open", {"section": "extensions"})
        worker.click(tray, "Delete Reminder…")
        assert not log.exists()

        pending = begin_delete(worker, tray)
        prior = len(worker.calls)
        worker.click(tray, "Refresh Calendar")
        tray = worker.wait_tray(lambda menu: "Mark Complete" in menu_titles(menu), prior)
        finish_delete(worker, pending, "Reminder action is no longer available")
        assert not log.exists()

        pending = begin_delete(worker, tray)
        view = worker.open("config", "index2")
        assert len(list(nodes(view["root"], "List.Item"))) == 2
        view = worker.call("config", "search-text-changed", searchText="Fixture Tasks")
        row, = nodes(view["root"], "List.Item")
        view = worker.call("config", "invoke-action", actionId=row["actionIds"][1])
        assert ("host.settings.open", {"section": "extensions"}) == worker.calls[-1]
        row, = nodes(view["root"], "List.Item")
        prior = len(worker.calls)
        view = worker.call("config", "invoke-action", actionId=row["actionIds"][0])
        row, = nodes(view["root"], "List.Item")
        assert row["accessories"] == [{"text": "Disabled"}]
        worker.wait_tray(lambda menu: "Mark Complete" not in menu_titles(menu), prior)
        finish_delete(worker, pending, "Reminder action is no longer available")
        assert not log.exists()
        prior = len(worker.calls)
        worker.call("config", "invoke-action", actionId=row["actionIds"][0])
        tray = worker.wait_tray(lambda menu: "Mark Complete" in menu_titles(menu), prior)

        for changes, error in [
            ({"sourceId": "another-synthetic-list"}, "Reminder is no longer writable in the original list"),
            ({"title": "Edited title"}, "Reminder changed"),
            ({"modifiedAt": "fixture-revision-2"}, "Reminder changed"),
        ]:
            pending = begin_delete(worker, tray)
            changed = {**data["reminders"][0], **changes}
            fixture.write_text(json.dumps({**data, "reminders": [changed]}))
            prior = len(worker.calls)
            finish_delete(worker, pending, error)
            assert not log.exists()
            worker.wait_tray(lambda menu: "Mark Complete" in menu_titles(menu), prior)
            fixture.write_text(json.dumps(data))
            prior = len(worker.calls)
            worker.request("background.activate", key="menubar-calendar", data={"preferences": prefs})
            tray = worker.wait_tray(lambda menu: "Mark Complete" in menu_titles(menu), prior)

        first = begin_delete(worker, tray)
        second = begin_delete(worker, tray)
        prior = len(worker.calls)
        finish_delete(worker, first)
        finish_delete(worker, second, "Reminder action is no longer available")
        assert len(log.read_text().splitlines()) == 1
        assert load_last(log) == {"action": "delete", "id": "fixture-reminder", "sourceId": "synthetic-list"}
        tray = worker.wait_tray(lambda menu: "Mark Complete" in menu_titles(menu), prior)
        worker.click(tray, "Mark Complete")
        assert load_last(log) == {"action": "complete", "id": "fixture-reminder", "sourceId": "synthetic-list"}
        view = worker.call("config", "search-text-changed", searchText="Team")
        row, = nodes(view["root"], "List.Item")
        assert row["title"] == "Fixture Team"
        prior = len(worker.calls)
        view = worker.call("config", "invoke-action", actionId=row["actionIds"][0])
        row, = nodes(view["root"], "List.Item")
        assert row["accessories"] == [{"text": "Disabled"}]
        worker.wait_tray(lambda menu: "Open Link" not in menu_titles(menu) and "Mark Complete" in menu_titles(menu), prior)
        durable = next(p for name, p in worker.calls if name == "host.background.retain")
    with Worker(bins, "menubar-calendar", profile, trace, env, effects) as worker:
        assert worker.request("background.activate", key=durable["key"], data=durable["data"]) is True
        tray = worker.wait_tray(lambda menu: "Mark Complete" in menu_titles(menu))
        assert not any("Fixture Planning" in title for title in menu_titles(tray))
        fixture.write_text(json.dumps({**data, "events": [], "eventAccess": "denied"}))
        start = len(worker.calls)
        worker.click(tray, "Refresh Calendar")
        tray = worker.wait_tray(lambda menu: "Allow Calendar Access" in menu_titles(menu), prior=start)
        worker.click(tray, "Remove Menubar Calendar")
        assert [method for method, _ in worker.calls[-2:]] == ["host.background.release", "host.tray.remove"]
    return {"calendarAndReminders": True, "eventAndReminderDeepLinks": True, "configureAndSearch": True, "durableSelectionAndRestore": True,
            "reminderMutationsAndConfirmation": True, "permissionUnavailable": True, "settingsRoute": True,
            "rejectsDeleteAfterRefresh": True, "rejectsDeleteAfterSourceDisable": True,
            "rejectsDeleteAfterTargetMoves": True, "rejectsDeleteAfterTargetEdit": True,
            "rejectsDuplicatePendingConfirmation": True}


def load_last(path):
    return json.loads(path.read_text().splitlines()[-1])


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("bins", type=Path)
    parser.add_argument("queue", type=Path)
    parser.add_argument("evidence", type=Path)
    args = parser.parse_args()
    assert platform.system() == "Darwin" and platform.machine() == "arm64"
    pins(args.queue)
    args.evidence.mkdir(parents=True, exist_ok=True)
    summary = {}
    with TemporaryDirectory(prefix="tezbar-daily-menubar-fixtures-") as folder:
        for slug, test in zip(SLUGS, [test_flow, test_weather, test_calendar]):
            with (args.evidence / f"{slug}-protocol.jsonl").open("w", encoding="utf-8") as trace:
                summary[slug] = {"status": "passed", **test(args.bins, Path(folder), trace)}
                summary[slug]["fixtureExecutableSha256"] = hashlib.sha256((args.bins / slug).read_bytes()).hexdigest()
                print(slug, "passed", flush=True)
    (args.evidence / "protocol-summary.json").write_text(json.dumps(summary, indent=2) + "\n")


if __name__ == "__main__":
    main()
