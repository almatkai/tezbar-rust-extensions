"""Protocol tests for the work-services lane. Run through tools/verify.py."""
import base64
from datetime import date, datetime, timedelta, timezone
import json
from pathlib import Path
import sys
from urllib.parse import parse_qs

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
SECRET = "secret-token-w13"
LONG = "Очень длинный текст 🎉 " * 400


# ---- helpers ----

def soon(**ahead):
    at = datetime.now(timezone.utc) + timedelta(**ahead)
    return at.strftime("%Y-%m-%dT%H:%M:%SZ")


def toast(reply):
    effect = reply["effects"][0]
    # The app shows one line, "title: message"; see common/src/reply.rs.
    title, _, message = effect["title"].partition(": ")
    return effect["style"], title, message


def unchanged(reply):
    return "root" not in reply


def markdown(view):
    return view["root"]["props"]["markdown"]


def fields(view):
    return {n["props"]["id"]: n["props"] for n in nodes(view["root"])
            if n["type"].startswith("Form.") and n["type"].count(".") == 1 and n["props"].get("id")}


def options(view, field):
    node = next(n for n in nodes(view["root"]) if (n.get("props") or {}).get("id") == field)
    return [n["props"]["value"] for n in nodes(node) if n["type"].endswith(".Item")]


def submit(port, session, view, title, /, **typed):
    """Sends a form as the app does: every field, with what the user changed."""
    values = {}
    for name, props in fields(view).items():
        values[name] = props.get("value", props.get("defaultValue"))
        if values[name] is None:
            values[name] = (options(view, name) or [""])[0]
    return port.act(session, action(view, title), **{**values, **typed})


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def dropdown(port, session, view, value):
    return port.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value=value)


def answers(*replies):
    """The user's answers to confirmation dialogs, in order."""
    left = list(replies)
    return lambda _: {"response": left.pop(0)}


def calls(port, method):
    return [params for name, params in port.calls if name == method]


def sent(seen, method, path):
    return [json.loads(call[5]) if call[5] else None for call in seen if call[0] == method and call[2] == path]


def header(call, name):
    return next((v for k, v in call[4].items() if k.lower() == name), None)


def no_secret(data, *replies):
    assert SECRET not in json.dumps(replies), "The key is in a view"
    for file in Path(data).rglob("*"):
        if file.is_file():
            assert SECRET.encode() not in file.read_bytes(), f"The key is stored in {file.name}"


def needs_setup(data, slug, commands):
    """Without a key every view says what is missing and leads to the settings."""
    with Port(BINS, LANE, slug, data, {"host.settings.open": True}) as port:
        for command in commands:
            session, view = port.open(command)
            assert "in the settings" in markdown(view), (command, view)
            port.act(session, action(view, "Open Settings"))
            assert port.calls.pop() == ("host.settings.open", {"section": "extensions"})


BAD = [(401, {"message": f"bad key {SECRET}"}), (404, "gone"), (429, {}), (503, "down"), (200, "not json")]


def recovers(data, slug, command, good, prefs, expected):
    """Each failure is a readable screen, and Refresh repeats the attempt."""
    state = {"bad": BAD[0]}
    with web(lambda *call: state["bad"] or good(*call)) as (origin, _):
        with Port(BINS, LANE, slug, data, {}, origin) as port:
            session, view = port.open(command, preferences=prefs)
            for bad in BAD:
                state["bad"] = bad
                view = port.act(session, action(view, "Refresh"))
                text = json.dumps(view["root"], ensure_ascii=False)
                assert "Could not load" in text, (bad, text)
                action(view, "Open Settings")
                no_secret(data, view)
            state["bad"] = None
            view = port.act(session, action(view, "Refresh"))
            assert expected in json.dumps(view["root"], ensure_ascii=False), view


# ---- parcel ----

CARRIERS = {"ups": "UPS", "dhl": {"name": "DHL Express"}}
PARCEL = {"apiKey": SECRET}


def parcel(method, host, path, query, headers, body):
    assert host == "api.parcel.app", host
    if path == "/external/supported_carriers.json":
        return 200, CARRIERS
    if path == "/external/deliveries/":
        if "recent" in query:
            return 200, {"success": True, "deliveries": []}
        return 200, {"success": True, "deliveries": [
            {"carrier_code": "ups", "tracking_number": "1Z 9/я", "description": "Наушники 🎧", "status_code": 2,
             "date_expected": f"{date.today() + timedelta(days=1)} 00:00:00",
             "events": [{"event": "Departed", "date": "June 5, 2025 14:05", "location": "Kyiv"}]},
            {"carrier_code": "dhl", "tracking_number": "77", "description": LONG, "status_code": 0},
            {"broken": True}]}
    return 200, {"success": True}


def test_parcel_shows_deliveries(data):
    with web(parcel) as (origin, seen):
        effects = {"host.shell.open": True, "host.clipboard.write": True, "host.window.launchCommand": True}
        with Port(BINS, LANE, "parcel", data, effects, origin) as port:
            session, view = port.open("my-deliveries", preferences=PARCEL)
            assert len(titles(view)) == 2 and titles(view)[0] == "Наушники 🎧", titles(view)
            row = items(view)[0]
            text = json.dumps(view["root"], ensure_ascii=False)
            assert "Tomorrow" in text and "Kyiv" in text and "UPS" in text and "In Transit" in text, text
            port.act(session, action(view, "Copy Tracking Number", row))
            assert calls(port, "host.clipboard.write")[0]["text"] == "1Z 9/я"
            port.act(session, action(view, "Track on Website", row))
            target = calls(port, "host.shell.open")[0]["target"]
            assert target.startswith("https://parcel.app/webtrack.php") and "1Z%209%2F" in target, target
            port.act(session, action(view, "Add New Delivery", row))
            assert calls(port, "host.window.launchCommand") == [{"commandName": "add-delivery"}]
            view = dropdown(port, session, view, "recent")
            assert items(view, "List.EmptyView")[0]["title"] == "No recent deliveries", view
            view = port.act(session, action(view, "Show Active Deliveries"))
            assert len(titles(view)) == 2
            no_secret(data, view)
        assert all(header(call, "api-key") == SECRET for call in seen if call[2].endswith("deliveries/"))


def test_parcel_add_keeps_typed_text(data):
    state = {"fail": True}

    def routes(method, *rest):
        if method == "POST" and state["fail"]:
            return 400, {"success": False, "error_message": f"Limit reached for {SECRET}"}
        return parcel(method, *rest)

    typed = {"trackingNumber": " 1Z999 ", "carrierCode": "dhl", "description": "Книга 📚"}
    with web(routes) as (origin, seen):
        with Port(BINS, LANE, "parcel", data, {"host.window.launchCommand": True}, origin) as port:
            session, view = port.open("add-delivery", preferences=PARCEL)
            assert options(view, "carrierCode") == ["", "dhl", "ups"], options(view, "carrierCode")
            view = submit(port, session, view, "Add Delivery", trackingNumber="1", description="x")
            assert toast(view)[1:] == ("Delivery not added", "Choose a carrier"), view
            view = submit(port, session, view, "Add Delivery", confirmationNotification=True, **typed)
            assert toast(view)[0] == "failure" and "Limit reached for [hidden]" in toast(view)[2], view
            kept = fields(view)
            assert {k: kept[k]["defaultValue"] for k in typed} == typed, kept
            assert kept["confirmationNotification"]["defaultValue"] is True
            state["fail"] = False
            view = submit(port, session, view, "Add Delivery")
            assert toast(view)[1] == "Delivery added" and "Книга" in markdown(view), view
            body = sent(seen, "POST", "/external/add-delivery/")
            assert len(body) == 2 and body[1]["tracking_number"] == "1Z999" and body[1]["carrier_code"] == "dhl"
            assert body[1]["send_push_confirmation"] is True, body
            port.act(session, action(view, "Show My Deliveries"))
            assert calls(port, "host.window.launchCommand") == [{"commandName": "my-deliveries"}]
            view = port.act(session, action(view, "Add Another Delivery"))
            assert fields(view)["trackingNumber"]["defaultValue"] == ""


def test_parcel_reports_problems(data):
    needs_setup(data, "parcel", ["my-deliveries", "add-delivery"])
    recovers(data, "parcel", "my-deliveries", parcel, PARCEL, "Наушники")


# ---- calendly ----

CALENDLY = {"accessToken": SECRET}
CAL = "https://api.calendly.com"


class Calendly:
    def __init__(self):
        self.fail = None
        self.meetings = ["m1", "m2"]
        self.slot = soon(days=2)
        self.free = True

    def __call__(self, method, host, path, query, headers, body):
        assert host == "api.calendly.com", host
        if self.fail and self.fail[0] == (method, path):
            return self.fail[1]
        kind = {"uri": f"{CAL}/event_types/t1", "name": "Встреча 🎉", "slug": "intro", "duration": 30, "kind": "solo",
                "scheduling_url": "https://calendly.com/ann/intro",
                "locations": [{"kind": "zoom_conference"}, {"kind": "outbound_call"}]}
        if path == "/users/me":
            return 200, {"resource": {"uri": f"{CAL}/users/u1", "slug": "ann", "timezone": "Europe/Kyiv",
                                      "scheduling_url": "https://calendly.com/ann"}}
        if path == "/event_types":
            if "page_token" in query:
                return 200, {"collection": [{**kind, "uri": f"{CAL}/event_types/t2", "name": LONG}], "pagination": {}}
            return 200, {"collection": [kind], "pagination": {"next_page_token": "p2"}}
        if path.startswith("/event_types/"):
            return 200, {"resource": kind}
        if path == "/event_type_available_times":
            times = [{"status": "available", "start_time": self.slot}] if self.free else []
            return 200, {"collection": times, "pagination": {}}
        if path == "/scheduling_links":
            return 201, {"resource": {"booking_url": "https://calendly.com/d/one-time"}}
        if path == "/scheduled_events":
            return 200, {"collection": [
                {"uri": f"{CAL}/scheduled_events/{m}", "name": "Созвон", "start_time": soon(days=1),
                 "end_time": soon(days=1, minutes=30), "location": {"join_url": "https://zoom.us/j/1"}}
                for m in self.meetings], "pagination": {}}
        if path.endswith("/invitees") and method == "GET":
            return 200, {"collection": [{"name": "Иван Petrov", "email": "ivan@example.com",
                                         "reschedule_url": "https://calendly.com/reschedulings/1"}]}
        if path.endswith("/cancellation"):
            self.meetings.remove(path.split("/")[2])
            return 201, {"resource": {}}
        if path == "/invitees":
            return 201, {"resource": {"reschedule_url": "https://calendly.com/reschedulings/2",
                                      "cancel_url": "https://calendly.com/cancellations/2"}}
        return 404, {"title": "Resource Not Found"}


def test_calendly_shares_links(data):
    with web(Calendly()) as (origin, seen):
        effects = {"host.clipboard.write": True, "host.shell.open": True}
        with Port(BINS, LANE, "calendly", data, effects, origin) as port:
            session, view = port.open("calendly", preferences=CALENDLY)
            assert len(titles(view)) == 4 and "Встреча 🎉" in titles(view), titles(view)
            port.act(session, action(view, "Copy My Link"))
            row = next(i for i in items(view) if i["title"] == "Встреча 🎉")
            assert row["actionIds"][0] == action(view, "Copy Meeting URL", row)
            port.act(session, action(view, "Copy Single Use Link", row))
            copied = [c["text"] for c in calls(port, "host.clipboard.write")]
            assert copied == ["https://calendly.com/ann", "https://calendly.com/d/one-time"], copied
            assert sent(seen, "POST", "/scheduling_links") == [
                {"max_event_count": 1, "owner": f"{CAL}/event_types/t1", "owner_type": "EventType"}]
            _, view = port.open("calendly", preferences={**CALENDLY, "defaultAction": "one-time"})
            row = next(i for i in items(view) if i["title"] == "Встреча 🎉")
            assert row["actionIds"][0] == action(view, "Copy Single Use Link", row)
        assert all(header(call, "authorization") == f"Bearer {SECRET}" for call in seen)


def test_calendly_event_types_offer_times(data):
    service = Calendly()
    with web(service) as (origin, _):
        with Port(BINS, LANE, "calendly", data, {"host.clipboard.write": True}, origin) as port:
            session, view = port.open("event-types", preferences=CALENDLY)
            row = items(view)[0]
            port.act(session, action(view, "Copy Next Available Times", row))
            text = calls(port, "host.clipboard.write")[0]["text"]
            local = datetime.strptime(service.slot, "%Y-%m-%dT%H:%M:%SZ").replace(tzinfo=timezone.utc).astimezone()
            assert local.strftime("%H:%M") in text and "https://calendly.com/ann/intro" in text, text
            service.free = False
            reply = port.act(session, action(view, "Copy Next Available Times", row))
            assert toast(reply)[0] == "failure" and "Nothing is free" in toast(reply)[2], reply
            view = port.act(session, action(view, "Book Meeting", row))
            assert view["root"]["type"] == "Form"
            view = back(port, session, view)
            assert titles(view)[0] == "Встреча 🎉", view


def test_calendly_cancels_once_after_confirmation(data):
    service = Calendly()
    with web(service) as (origin, seen):
        with Port(BINS, LANE, "calendly", data, {"host.dialog.confirm": answers(0, 1, 1)}, origin) as port:
            session, view = port.open("upcoming-meetings", preferences=CALENDLY)
            assert len(titles(view)) == 2 and "Иван Petrov" in json.dumps(view, ensure_ascii=False), view
            action(view, "Join Meeting"), action(view, "Reschedule Meeting")
            cancel = action(view, "Cancel Meeting", items(view)[0])
            assert unchanged(port.act(session, cancel))
            path = "/scheduled_events/m1/cancellation"
            assert sent(seen, "POST", path) == [], "A declined question must not cancel"
            view = port.act(session, cancel)
            assert sent(seen, "POST", path) == [{}] and len(titles(view)) == 1, view
            assert toast(view)[1] == "Meeting cancelled"
            assert "Иван Petrov" in calls(port, "host.dialog.confirm")[0]["message"]
            path = "/scheduled_events/m2/cancellation"
            service.fail = (("POST", path), (403, {"message": f"Not allowed {SECRET}"}))
            view = port.act(session, action(view, "Cancel Meeting"))
            assert toast(view) == ("failure", "Could not cancel the meeting", "Not allowed [hidden]"), view
            assert len(titles(view)) == 1 and len(sent(seen, "POST", path)) == 1


def test_calendly_books_once_and_keeps_text(data):
    service = Calendly()
    who = {"name": "Анна Maria Lee", "email": "anna@example.com"}
    with web(service) as (origin, seen):
        with Port(BINS, LANE, "calendly", data, {"host.dialog.confirm": answers(0, 1, 1)}, origin) as port:
            session, view = port.open("book-meeting", preferences=CALENDLY)
            assert options(view, "startTime") == ["", service.slot]
            view = submit(port, session, view, "Book Meeting", **{**who, "email": "anna"}, startTime=service.slot)
            assert toast(view)[2] == "Enter a valid email address", view
            assert fields(view)["name"]["defaultValue"] == who["name"]
            view = port.act(session, fields(view)["locationIndex"]["actionId"], value="1")
            assert "locationDetails" in fields(view)
            typed = {**who, "startTime": service.slot, "locationIndex": "1", "locationDetails": "+1 415 555 1234"}
            assert unchanged(submit(port, session, view, "Book Meeting", **typed))
            assert sent(seen, "POST", "/invitees") == []
            service.fail = (("POST", "/invitees"), (503, "down"))
            view = submit(port, session, view, "Book Meeting", **typed)
            assert toast(view)[:2] == ("failure", "Meeting not booked"), view
            assert fields(view)["locationDetails"]["defaultValue"] == typed["locationDetails"]
            assert fields(view)["startTime"]["defaultValue"] == service.slot
            service.fail = None
            view = submit(port, session, view, "Book Meeting")
            assert "Meeting booked" in markdown(view), view
            bodies = sent(seen, "POST", "/invitees")
            assert len(bodies) == 2 and bodies[1]["invitee"] == {
                "name": who["name"], "first_name": "Анна", "last_name": "Maria Lee", "email": who["email"],
                "timezone": "Europe/Kyiv"}, bodies
            assert bodies[1]["location"] == {"kind": "outbound_call", "location": "+1 415 555 1234"}
            no_secret(data, view)


def test_calendly_refuses_a_taken_slot(data):
    service = Calendly()
    with web(service) as (origin, seen):
        with Port(BINS, LANE, "calendly", data, {}, origin) as port:
            session, view = port.open("book-meeting", preferences=CALENDLY)
            service.free = False
            view = submit(port, session, view, "Book Meeting", name="A", email="a@b.co", startTime=service.slot)
            assert "no longer free" in toast(view)[2] and sent(seen, "POST", "/invitees") == [], view


def test_calendly_reports_problems(data):
    needs_setup(data, "calendly", ["calendly", "upcoming-meetings", "event-types", "book-meeting"])
    recovers(data, "calendly", "event-types", Calendly(), CALENDLY, "Встреча")


# ---- harvest ----

HARVEST = {"token": SECRET, "accountID": "42"}
ZONE = datetime.now().astimezone().tzinfo


class Harvest:
    def __init__(self):
        self.fail = None
        self.company = {"base_uri": "https://acme.harvestapp.com", "wants_timestamp_timers": False,
                        "time_format": "decimal", "clock": "12h"}
        today = str(date.today())
        self.entries = [self.entry(1, today, hours=None, started_time="11:00pm", ended_time="1:00am"),
                        self.entry(2, today, hours=0.5, notes="Отчёт 📊")]

    @staticmethod
    def entry(key, day, **more):
        return {"id": key, "spent_date": day, "hours": 1.0, "is_running": False, "notes": None,
                "project": {"id": 5, "name": "Сайт"}, "task": {"id": 7, "name": "Dev"},
                "client": {"id": 3, "name": "Acme"}, "updated_at": f"2026-01-01T00:00:0{key % 10}Z", **more}

    def __call__(self, method, host, path, query, headers, body):
        assert host == "api.harvestapp.com", host
        if self.fail and self.fail[0] == (method, path):
            return self.fail[1]
        path = path.removeprefix("/v2")
        query = parse_qs(query)
        if path == "/users/me":
            return 200, {"id": 9}
        if path == "/company":
            return 200, self.company
        if path == "/users/me/project_assignments":
            return 200, {"next_page": None, "project_assignments": [
                {"project": {"id": 5, "name": "Сайт", "code": "S"}, "client": {"id": 3, "name": "Acme"},
                 "task_assignments": [{"task": {"id": 7, "name": "Dev"}}, {"task": {"id": 8, "name": "QA"}}]},
                {"project": {"id": 6, "name": "App"}, "client": {"id": 4, "name": "Beta"},
                 "task_assignments": [{"task": {"id": 8, "name": "QA"}}]}]}
        if path == "/time_entries" and method == "GET":
            assert query["user_id"] == ["9"], query
            found = [e for e in self.entries if
                     (e["is_running"] if "is_running" in query else e["spent_date"] == query["from"][0])]
            page = int(query["page"][0])
            return 200, {"time_entries": found[page - 1:page], "next_page": page + 1 if page < len(found) else None}
        if path == "/time_entries":
            data = json.loads(body)
            entry = self.entry(len(self.entries) + 10, data["spent_date"], hours=data.get("hours", 0),
                               is_running="hours" not in data, notes=data.get("notes"))
            self.entries.append(entry)
            return 201, entry
        key, _, verb = path.removeprefix("/time_entries/").partition("/")
        entry = next(e for e in self.entries if str(e["id"]) == key)
        if method == "DELETE":
            self.entries.remove(entry)
            return 200, ""
        if verb:
            entry["is_running"] = verb == "restart"
        else:
            entry.update({k: v for k, v in json.loads(body).items() if k in ("notes", "hours")})
        return 200, entry


def test_harvest_totals_entries_across_midnight(data):
    service = Harvest()
    with web(service) as (origin, seen):
        with Port(BINS, LANE, "harvest", data, {"host.shell.open": True}, origin) as port:
            session, view = port.open("listTimeEntries", preferences=HARVEST)
            sections = titles(view, "List.Section")
            assert sections == ["Today: 2.50"], sections
            assert "2.00" in json.dumps(items(view)), items(view)
            assert "Отчёт 📊" in [i["subtitle"] for i in items(view)]
            port.act(session, action(view, "Open Harvest Website"))
            assert calls(port, "host.shell.open") == [{"target": "https://acme.harvestapp.com/time/week"}]
            view = port.act(session, action(view, "Previous Day"))
            assert items(view, "List.EmptyView")[0]["title"] == "No time entries"
            view = port.act(session, action(view, "Back to Today"))
            assert len(titles(view)) == 2
            _, view = port.open("listTimeEntries",
                                preferences={**HARVEST, "timeFormat": "hours_minutes", "titleDisplay": "task"})
            assert titles(view, "List.Section") == ["Today: 2:30"] and titles(view) == ["Dev", "Dev"], view
            no_secret(data, view)
        assert all(header(call, "harvest-account-id") == "42" for call in seen)


def test_harvest_shows_a_timer_from_yesterday(data):
    service = Harvest()
    day = date.today() - timedelta(days=1)
    service.entries.append(service.entry(3, str(day), hours=5.0, is_running=True))
    with web(service) as (origin, seen):
        with Port(BINS, LANE, "harvest", data, {}, origin) as port:
            session, view = port.open("listTimeEntries", preferences=HARVEST)
            assert titles(view, "List.Section") == ["Still running from Yesterday", "Today: 2.50"], view
            view = port.act(session, action(view, "Stop Timer"))
            assert toast(view)[1] == "Timer stopped" and len(titles(view, "List.Section")) == 1
            assert len(sent(seen, "PATCH", "/v2/time_entries/3/stop")) == 1


def test_harvest_deletes_once_after_confirmation(data):
    service = Harvest()
    with web(service) as (origin, seen):
        with Port(BINS, LANE, "harvest", data, {"host.dialog.confirm": answers(0, 1, 1)}, origin) as port:
            session, view = port.open("listTimeEntries", preferences=HARVEST)
            delete = action(view, "Delete Time Entry", items(view)[0])
            deletes = lambda: [c[2] for c in seen if c[0] == "DELETE"]  # noqa: E731
            assert unchanged(port.act(session, delete)) and deletes() == []
            view = port.act(session, delete)
            assert deletes() == ["/v2/time_entries/2"] and len(titles(view)) == 1, (deletes(), titles(view))
            assert toast(view)[1] == "Time entry deleted"
            service.fail = (("DELETE", "/v2/time_entries/1"), (422, {"message": f"Entry is locked {SECRET}"}))
            view = port.act(session, action(view, "Delete Time Entry"))
            assert toast(view)[::2] == ("failure", "Entry is locked [hidden]") and len(titles(view)) == 1, view


def test_harvest_new_entry_keeps_text(data):
    service = Harvest()
    with web(service) as (origin, seen):
        with Port(BINS, LANE, "harvest", data, {}, origin) as port:
            session, view = port.open("new", preferences=HARVEST)
            assert fields(view)["project_id"]["value"] == "5" and options(view, "task_id") == ["7", "8"], view
            view = port.act(session, fields(view)["project_id"]["actionId"], value="6")
            assert fields(view)["task_id"]["value"] == "8"
            view = submit(port, session, view, "Save Time Entry", notes=LONG, hours="много")
            assert toast(view)[1] == "Not saved" and fields(view)["hours"]["error"], view
            assert fields(view)["notes"]["defaultValue"] == LONG and fields(view)["hours"]["defaultValue"] == "много"
            service.fail = (("POST", "/v2/time_entries"), (503, "down"))
            view = submit(port, session, view, "Save Time Entry", hours="1h + 15m")
            assert toast(view)[0] == "failure" and fields(view)["hours"]["defaultValue"] == "1h + 15m", view
            service.fail = None
            view = submit(port, session, view, "Save Time Entry")
            assert toast(view)[1] == "Time entry created, 1.25" and len(titles(view)) == 3, view
            bodies = sent(seen, "POST", "/v2/time_entries")
            assert bodies[-1] == {"project_id": 6, "task_id": 8, "spent_date": str(date.today()),
                                  "notes": LONG.strip(), "hours": 1.25} and len(bodies) == 2, bodies
            session, view = port.open("new", preferences=HARVEST)
            assert fields(view)["project_id"]["value"] == "6", "The last project is remembered"


def test_harvest_edits_and_restarts(data):
    service = Harvest()
    with web(service) as (origin, seen):
        with Port(BINS, LANE, "harvest", data, {}, origin) as port:
            session, view = port.open("listTimeEntries", preferences=HARVEST)
            row = items(view)[0]
            view = port.act(session, action(view, "Edit Time Entry", row))
            assert fields(view)["notes"]["defaultValue"] == "Отчёт 📊"
            view = submit(port, session, view, "Update Time Entry", notes="")
            body = sent(seen, "PATCH", "/v2/time_entries/2")
            assert body == [{"project_id": 5, "task_id": 7, "spent_date": str(date.today()), "notes": ""}], body
            view = port.act(session, action(view, "Start Timer", items(view)[0]))
            assert toast(view)[1] == "Timer started" and "Running" in json.dumps(view), view


def test_harvest_favorites(data):
    service = Harvest()
    with web(service) as (origin, seen):
        with Port(BINS, LANE, "harvest", data, {"host.dialog.confirm": answers(0, 1)}, origin) as port:
            session, view = port.open("listFavorites", preferences=HARVEST)
            view = port.act(session, action(view, "Add New Favorite"))
            view = submit(port, session, view, "Add Favorite", notes="Ревью", hours="0:30")
            assert titles(view) == ["Сайт"] and "0.50" in json.dumps(items(view)), view
            view = port.act(session, action(view, "Create Time Entry"))
            assert toast(view)[1] == "Time entry created" and len(titles(view)) == 3, view
            assert sent(seen, "POST", "/v2/time_entries")[0]["hours"] == 0.5
            view = back(port, session, view)
            view = port.act(session, action(view, "Edit Favorite"))
            view = submit(port, session, view, "Save Favorite", hours="")
            view = port.act(session, action(view, "Start Timer"))
            assert toast(view)[1] == "Timer started" and "hours" not in sent(seen, "POST", "/v2/time_entries")[1]
            delete = action(view, "Delete Favorite")
            assert unchanged(port.act(session, delete))
            view = port.act(session, delete)
            assert items(view, "List.EmptyView")[0]["title"] == "No favorites yet", view


def test_harvest_stop_and_toggle(data):
    service = Harvest()
    with web(service) as (origin, seen):
        with Port(BINS, LANE, "harvest", data, {}, origin) as port:
            say = lambda command: json.dumps(port.open(command, preferences=HARVEST)[1], ensure_ascii=False)  # noqa: E731
            assert "No timer is running" in say("stopTimer")
            assert "Timer started: Сайт" in say("toggleTimer") and service.entries[1]["is_running"]
            assert "Timer stopped" in say("toggleTimer") and not service.entries[1]["is_running"]
            service.entries[1]["is_running"] = True
            assert "Timer stopped" in say("stopTimer")
            port.open("stopTimer", error="token and account ID")
            service.fail = (("GET", "/v2/time_entries"), (503, "down"))
            port.open("toggleTimer", preferences=HARVEST, error="having problems")


MENU = {
    "host.tray.set": {"ok": True},
    "host.tray.remove": True,
    "host.background.retain": lambda params: {"retained": True, "key": params["key"]},
    "host.background.release": True,
}


def valid_menu(entry):
    ids = []

    def walk(rows):
        for row in rows:
            assert isinstance(row["title"], str) and row["id"].isascii() and row["id"][0].isalnum(), row
            assert row.get("kind") in (None, "section", "separator", "submenu"), row
            ids.append(row["id"])
            walk(row.get("items", []))

    walk(entry["items"])
    assert len(ids) == len(set(ids)) and len(ids) <= 128, ids
    return json.dumps(entry["items"], ensure_ascii=False)


def test_harvest_menu(data):
    service = Harvest()
    service.entries[1]["is_running"] = True
    status = data / "status"
    prefs = {**HARVEST, "statusFolder": str(status)}
    with web(service) as (origin, seen):
        with Port(BINS, LANE, "harvest", data / "own", MENU, origin) as port:
            port.open("menu-bar", preferences=prefs)
            entry = calls(port, "host.tray.set")[-1]
            text = valid_menu(entry)
            assert entry["title"] == "0.50" and "Сайт: Dev" in text and "Stop Timer" in text, entry
            assert json.loads((status / "currentTimer.json").read_text(encoding="utf-8"))["id"] == 2
            assert SECRET not in json.dumps(port.calls), "The token must not leave memory"
            assert calls(port, "host.background.retain")[0]["durable"] is True
            port.request("background.event", resourceId="menu-bar", actionId="stop")
            assert len(sent(seen, "PATCH", "/v2/time_entries/2/stop")) == 1
            assert "No timer running" in valid_menu(calls(port, "host.tray.set")[-1])
            assert not (status / "currentTimer.json").exists()
            count = len(calls(port, "host.tray.set"))
            port.request("background.event", resourceId="menu-bar", actionId="refresh")
            assert len(calls(port, "host.tray.set")) == count + 1
            port.request("background.event", resourceId="menu-bar", actionId="turn-off")
            assert calls(port, "host.background.release") == [{"key": "menu-bar"}]
            assert calls(port, "host.tray.remove") == [{"resourceId": "menu-bar"}]


def test_harvest_menu_after_a_restart(data):
    service = Harvest()
    service.entries[1]["is_running"] = True
    with web(service) as (origin, seen):
        with Port(BINS, LANE, "harvest", data, MENU, origin) as port:
            port.request("background.activate", key="menu-bar", data={"showTimerInMenuBar": True})
            assert "to connect Harvest" in valid_menu(calls(port, "host.tray.set")[-1])
            assert seen == [], "Without the token nothing is requested"
            # Any command brings the account back.
            port.open("listTimeEntries", preferences=HARVEST)
            port.request("background.event", resourceId="menu-bar", actionId="refresh")
            assert "Сайт: Dev" in valid_menu(calls(port, "host.tray.set")[-1])
            port.request("background.activate", key="other", data={}, error="Unknown background key")


def test_harvest_reports_problems(data):
    needs_setup(data, "harvest", ["new", "listTimeEntries", "listFavorites"])
    recovers(data, "harvest", "listTimeEntries", Harvest(), HARVEST, "Сайт")


# ---- reclaim-ai ----

RECLAIM = {"apiToken": SECRET}


class Reclaim:
    def __init__(self, assistant=False):
        self.fail = None
        self.assistant = assistant
        self.tasks = [
            {"id": 7, "title": "Отчёт 📊", "status": "SCHEDULED", "priority": "P1", "timeChunksRemaining": 6,
             "due": soon(days=3)},
            {"id": 8, "title": "Старое", "status": "ARCHIVED", "timeChunksSpent": 4}]
        self.pool = [{"id": "RECLAIM:96304", "title": "Пул", "completed": False}]

    def __call__(self, method, host, path, query, headers, body):
        assert host == "api.app.reclaim.ai", host
        path = path.removeprefix("/api")
        if self.fail and self.fail[0] == (method, path):
            return self.fail[1]
        if path == "/users/current":
            return 200, {"id": "u", "settings": {"format24HourTime": True}, "features": {
                "scheduler": 15, "assistant": {"enabled": self.assistant},
                "taskSettings": {"defaults": {"timeChunksRequired": 4, "minChunkSize": 2, "maxChunkSize": 8}}}}
        if path == "/events":
            return 200, [
                {"eventId": "now", "key": "1/now", "title": "🔒 Отчёт", "eventStart": soon(minutes=-10),
                 "eventEnd": soon(minutes=20), "reclaimManaged": True, "onlineMeetingUrl": "https://meet.example/1",
                 "assist": {"eventType": "TASK_ASSIGNMENT", "taskId": 7}},
                {"eventStart": "bad"}]
        if path == "/moment/next":
            return 200, {"event": {"eventId": "later", "title": "Созвон", "eventStart": soon(minutes=60),
                                   "eventEnd": soon(minutes=90)}}
        if path == "/smart-habits":
            return 200, []
        if path == "/tasks" and method == "GET":
            return 200, self.tasks
        if path == "/reclaim-tasks" and method == "GET":
            return 200, self.pool
        if path in ("/tasks", "/reclaim-tasks"):
            return 200, {"id": 99, "link": {"url": "https://app.reclaim.ai/x/99"}}
        if path.startswith("/tasks/") or path.startswith("/reclaim-tasks/"):
            rows = self.pool if "reclaim" in path else self.tasks
            rows[0].update(json.loads(body))
            return 200, rows[0]
        if path.startswith("/planner/"):
            if path == "/planner/done/task/7":
                self.tasks[0]["status"] = "ARCHIVED"
            return 200, {}
        if path == "/timeschemes":
            return 200, [{"id": "s2", "title": "Personal Hours", "features": ["TASK_ASSIGNMENT"]},
                         {"id": "s1", "title": "Working Hours", "taskCategory": "WORK", "features": ["TASK_ASSIGNMENT"]}]
        if path == "/interpreter/message":
            return 200, {"interpretedPlans": [
                {"planDetails": {"title": "Слайды", "durationTimeChunks": 16, "due": soon(days=2)}}]}
        if path == "/scheduling-link":
            return 200, [{"id": "l1", "title": "Интро", "pageSlug": "ann", "slug": "intro", "durations": [30],
                          "organizers": [{"organizer": {"name": "Ann", "userId": "u"}, "timePolicyType": "WORK"}]},
                         {"id": "l2", "title": "Other", "pageSlug": "ann", "slug": "two"}]
        if path == "/scheduling-link/group":
            return 200, [{"name": "Team", "linkIds": ["l1"]}]
        if path == "/scheduling-link/derivative":
            return 200, {"id": "d 1"}
        return 404, {}


def test_reclaim_calendar(data):
    service = Reclaim()
    with web(service) as (origin, seen):
        with Port(BINS, LANE, "reclaim-ai", data, {"host.shell.open": True}, origin) as port:
            session, view = port.open("my-calendar", preferences=RECLAIM)
            assert titles(view, "List.Section") == ["Now"] and titles(view) == ["Отчёт"], view
            port.act(session, action(view, "Join Meeting"))
            assert calls(port, "host.shell.open") == [{"target": "https://meet.example/1"}]
            view = port.act(session, action(view, "Stop"))
            assert toast(view)[1] == "Task stopped" and len(sent(seen, "POST", "/api/planner/stop/task/7")) == 1
            service.fail = (("POST", "/planner/restart/task/7"), (409, {"message": f"Too late {SECRET}"}))
            view = port.act(session, action(view, "Restart"))
            assert toast(view)[::2] == ("failure", "Too late [hidden]") and titles(view) == ["Отчёт"], view
            view = port.act(session, action(view, "Snooze Task"))
            assert "Until Tomorrow" in titles(view), view
            view = back(port, session, view)
            assert titles(view) == ["Отчёт"]
            no_secret(data, view)
        assert all(header(call, "authorization") == f"Bearer {SECRET}" for call in seen)


def test_reclaim_tasks(data):
    service = Reclaim()
    with web(service) as (origin, seen):
        with Port(BINS, LANE, "reclaim-ai", data, {}, origin) as port:
            session, view = port.open("list-tasks", preferences=RECLAIM)
            assert titles(view) == ["Отчёт 📊"] and titles(view, "List.Section") == ["Scheduled: 1"], view
            view = port.act(session, action(view, "Add Time"))
            row = next(i for i in items(view) if i["title"] == "30 Minutes")
            view = port.act(session, row["actionIds"][0])
            assert toast(view)[1] == "Added 30m"
            assert [c[3] for c in seen if c[2].endswith("add-time/task/7")] == ["minutes=30"]
            view = port.act(session, action(view, "Change Priority"))
            view = port.act(session, items(view)[3]["actionIds"][0])
            view = port.act(session, action(view, "Send to Up Next"))
            action(view, "Remove from Up Next")
            view = port.act(session, action(view, "Set Due Date"))
            reply = submit(port, session, view, "Set Due Date", due="пятница")
            assert unchanged(reply) and toast(reply)[0] == "failure"
            view = submit(port, session, view, "Set Due Date", due="2030-03-05 18:00")
            assert toast(view)[1] == "Due date set", view
            bodies = sent(seen, "PATCH", "/api/tasks/7")
            assert bodies[:2] == [{"priority": "P4"}, {"onDeck": True}] and bodies[2]["due"].startswith("2030-03-05T"), bodies
            view = port.act(session, action(view, "Mark as Done"))
            assert items(view, "List.EmptyView")[0]["title"] == "No open tasks", view
            view = dropdown(port, session, view, "DONE")
            assert sorted(titles(view)) == ["Отчёт 📊", "Старое"]
            action(view, "Mark Incomplete")


def test_reclaim_new_task_pool(data):
    service = Reclaim(assistant=True)
    with web(service) as (origin, seen):
        with Port(BINS, LANE, "reclaim-ai", data, {}, origin) as port:
            session, view = port.open("list-tasks", preferences=RECLAIM)
            assert titles(view) == ["Пул"]
            view = port.act(session, action(view, "Mark as Done"))
            assert sent(seen, "PATCH", "/api/reclaim-tasks/96304") == [{"completed": True}] and titles(view) == []


def test_reclaim_task_form_keeps_text(data):
    service = Reclaim()
    typed = {"title": "Слайды 🎉", "timeNeeded": "20m", "due": "2030-03-05 18:00", "notes": LONG}
    with web(service) as (origin, seen):
        with Port(BINS, LANE, "reclaim-ai", data, {"host.clipboard.write": RuntimeError("busy")}, origin) as port:
            session, view = port.open("task-form", preferences=RECLAIM)
            assert options(view, "timePolicy") == ["s1", "s2"] and fields(view)["timeNeeded"]["defaultValue"] == "1h"
            view = submit(port, session, view, "Create Task", **typed)
            assert "multiple of 15" in toast(view)[2], view
            assert {k: fields(view)[k]["defaultValue"] for k in typed} == typed
            service.fail = (("POST", "/tasks"), (500, "down"))
            view = submit(port, session, view, "Create Task", timeNeeded="1h 30m")
            assert toast(view)[1] == "Task not created" and fields(view)["title"]["defaultValue"] == typed["title"]
            service.fail = None
            view = submit(port, session, view, "Create Task")
            assert "Task created" in markdown(view) and "clipboard" not in markdown(view), view
            bodies = sent(seen, "POST", "/api/tasks")
            body = bodies[1]
            assert len(bodies) == 2 and body["timeChunksRequired"] == 6 and body["timeSchemeId"] == "s1", bodies
            assert body["eventCategory"] == "WORK" and body["due"].startswith("2030-03-05T") and "snoozeUntil" not in body
            view = port.act(session, action(view, "Create Another Task"))
            assert fields(view)["title"]["defaultValue"] == ""


def test_reclaim_quick_task(data):
    service = Reclaim()
    with web(service) as (origin, seen):
        with Port(BINS, LANE, "reclaim-ai", data, {"host.clipboard.write": True}, origin) as port:
            session, view = port.open("quick-task", preferences=RECLAIM)
            assert items(view, "List.EmptyView")[0]["title"] == "Describe a task"
            view = port.search(session, "Слайды 4h до пятницы")
            view = port.act(session, action(view, "Read This Text"))
            assert sent(seen, "POST", "/api/interpreter/message") == [
                {"message": "Слайды 4h до пятницы", "category": "task"}]
            view = port.act(session, action(view, "Review and Create"))
            form = fields(view)
            assert form["title"]["defaultValue"] == "Слайды" and form["timeNeeded"]["defaultValue"] == "4h", form
            view = submit(port, session, view, "Create Task")
            assert "clipboard" in markdown(view), view
            assert calls(port, "host.clipboard.write")[0]["text"] == "https://app.reclaim.ai/tasks/99"
            service.fail = (("POST", "/interpreter/message"), (200, {"interpretedPlans": []}))
            view = port.act(session, action(view, "Create Another Task"))
            view = port.search(session, "???")
            view = port.act(session, action(view, "Read This Text"))
            assert "found no task" in toast(view)[2], view
            view = port.act(session, action(view, "Fill In by Hand"))
            assert fields(view)["title"]["defaultValue"] == "???"


def test_reclaim_scheduling_links(data):
    with web(Reclaim()) as (origin, seen):
        effects = {"host.clipboard.write": True, "host.shell.open": True}
        with Port(BINS, LANE, "reclaim-ai", data, effects, origin) as port:
            session, view = port.open("scheduling-links", preferences=RECLAIM)
            assert titles(view, "List.Section") == ["Team", "Other"] and titles(view) == ["Интро", "Other"], view
            port.act(session, action(view, "Copy Link", items(view)[0]))
            assert calls(port, "host.clipboard.write") == [{"text": "https://app.reclaim.ai/m/ann/intro"}]
            port.act(session, action(view, "Create One-Off Link", items(view)[0]))
            assert sent(seen, "POST", "/api/scheduling-link/derivative") == [{"parentId": "l1"}]
            assert calls(port, "host.shell.open")[0]["target"].endswith("personalize=d%201")


def test_reclaim_menu(data):
    service = Reclaim()
    with web(service) as (origin, seen):
        effects = {**MENU, "host.shell.open": True}
        with Port(BINS, LANE, "reclaim-ai", data, effects, origin) as port:
            port.open("notifications", preferences=RECLAIM)
            entry = calls(port, "host.tray.set")[-1]
            text = valid_menu(entry)
            assert entry["title"].startswith("Next: Созвон in ") and "Отчёт" in text, entry
            assert SECRET not in json.dumps(port.calls)
            row = next(i for i in entry["items"] if i.get("kind") == "submenu")
            child = {i["title"]: i["id"] for i in row["items"]}
            port.request("background.event", resourceId="notifications", actionId=child["Join Meeting"])
            assert calls(port, "host.shell.open") == [{"target": "https://meet.example/1"}]
            port.request("background.event", resourceId="notifications", actionId=child["Stop"])
            assert len(sent(seen, "POST", "/api/planner/stop/task/7")) == 1
            service.fail = (("GET", "/events"), (503, "down"))
            port.request("background.event", resourceId="notifications", actionId="refresh")
            assert "having problems" in valid_menu(calls(port, "host.tray.set")[-1])
            service.fail = None
            port.open("notifications", preferences={**RECLAIM, "showNowEvent": True, "upcomingEventsCount": "999"})
            assert valid_menu(calls(port, "host.tray.set")[-1])
            port.request("background.event", resourceId="notifications", actionId="turn-off")
            assert calls(port, "host.tray.remove") == [{"resourceId": "notifications"}]


def test_reclaim_reports_problems(data):
    needs_setup(data, "reclaim-ai", ["quick-task", "my-calendar", "task-form", "scheduling-links", "list-tasks"])
    recovers(data, "reclaim-ai", "my-calendar", Reclaim(), RECLAIM, "Отчёт")


# ---- typefully ----

TYPEFULLY = {"apiKey": SECRET}
PNG = b"\x89PNG fake"


class Typefully:
    def __init__(self):
        self.fail = None
        self.sets = [{"id": 1, "name": "Команда", "username": "team", "team": {"id": "t", "name": "Studio"}},
                     {"id": 2, "name": "Анна 🎉", "username": "anna", "team": None}]
        self.drafts = [
            {"id": 11, "status": "draft", "draft_title": "Запуск", "preview": "Мы *открылись*",
             "private_url": "https://typefully.com/?d=11", "share_url": None, "tags": ["news"],
             "updated_at": soon(days=-1)},
            {"id": 12, "status": "scheduled", "preview": "later", "private_url": "https://typefully.com/?d=12",
             "share_url": "https://typefully.com/t/12", "tags": [], "scheduled_date": soon(days=9)},
            {"id": 13, "status": "scheduled", "preview": "sooner", "private_url": "https://typefully.com/?d=13",
             "tags": [], "scheduled_date": soon(days=3)},
            {"id": 14, "status": "published", "preview": LONG, "private_url": "https://typefully.com/?d=14",
             "tags": [], "published_at": soon(days=-9)}]
        self.polls = 0

    def __call__(self, method, host, path, query, headers, body):
        if host == "bucket.example":
            return 200, ""
        assert host == "api.typefully.com", host
        path = path.removeprefix("/v2/social-sets")
        if self.fail and self.fail[0] == (method, path):
            return self.fail[1]
        query = parse_qs(query)
        if path == "":
            offset = int(query["offset"][0])
            return 200, {"results": self.sets[offset:offset + 1], "limit": 1, "next": "more" if offset == 0 else None}
        number, _, rest = path.strip("/").partition("/")
        if not rest:
            return 200, {"platforms": {"x": {}, "linkedin": {} if number == "2" else None, "threads": None,
                                       "bluesky": None, "mastodon": None}}
        if rest == "tags":
            return 200, {"results": [{"slug": "news", "name": "Новости"}], "next": None}
        if rest == "media/upload":
            return 200, {"media_id": "m1", "upload_url": "https://bucket.example/put?sig=1"}
        if rest.startswith("media/"):
            self.polls += 1
            return 200, {"media_id": "m1", "status": "processing" if self.polls == 1 else "ready", "mime": "image/png",
                         "file_name": "a.png", "media_urls": {"medium": "https://cdn.example/a.png"}}
        if rest == "drafts" and method == "GET":
            wanted = query.get("status", [None])[0]
            return 200, {"results": [d for d in self.drafts if wanted in (None, d["status"])]}
        if rest == "drafts":
            draft = {"id": 50, "status": "draft", "preview": "Новый", "private_url": "https://typefully.com/?d=50"}
            return 201, draft
        draft = next(d for d in self.drafts if str(d["id"]) == rest.split("/")[1])
        if method == "DELETE":
            self.drafts.remove(draft)
            return 204, ""
        if method == "PATCH":
            draft["share_url"] = "https://typefully.com/t/new"
            return 200, draft
        return 200, {**draft, "scratchpad_text": "Заметка", "linkedin_published_url": "https://linkedin.com/p/1",
                     "platforms": {"x": {"enabled": True, "posts": [{"text": "Первый пост", "media_ids": ["m1"]}]},
                                   "linkedin": {"enabled": True, "posts": []}}}


POSTS = "/v2/social-sets/2/drafts"


def test_typefully_lists_drafts(data):
    service = Typefully()
    service.polls = 1
    with web(service) as (origin, seen):
        effects = {"host.clipboard.write": True, "host.shell.open": True}
        with Port(BINS, LANE, "typefully", data, effects, origin) as port:
            session, view = port.open("drafts", preferences=TYPEFULLY)
            assert titles(view) == ["Запуск"], view
            text = json.dumps(view["root"], ensure_ascii=False)
            for part in ("Первый пост", "https://cdn.example/a.png", "Новости", "Заметка", "LinkedIn", "Characters"):
                assert part in text, part
            port.act(session, action(view, "Open Draft"))
            port.act(session, action(view, "Copy Draft URL"))
            assert calls(port, "host.shell.open") == [{"target": "https://typefully.com/?d=11"}]
            view = port.act(session, action(view, "Share Draft & Copy URL"))
            assert toast(view)[1] == "Public link copied" and sent(seen, "PATCH", f"{POSTS}/11") == [{"share": True}]
            assert calls(port, "host.clipboard.write")[-1]["text"] == "https://typefully.com/t/new"
            action(view, "Copy Public URL"), action(view, "Open Share URL")
            count = len(seen)
            view = port.act(session, action(view, "Hide Preview"))
            assert view["root"]["props"]["isShowingDetail"] is False and len(seen) == count
            view = dropdown(port, session, view, "1")
            assert seen[-1][2].startswith("/v2/social-sets/1/"), seen[-1]
            _, view = port.open("view-scheduled", preferences=TYPEFULLY)
            assert titles(view) == ["sooner", "later"], titles(view)
            assert seen[-1][2].startswith("/v2/social-sets/1/"), "The last social set is remembered"
            _, view = port.open("view-posted", preferences=TYPEFULLY)
            assert len(titles(view)) == 1 and "View post" in json.dumps(view)
            no_secret(data, view)


def test_typefully_deletes_once_after_confirmation(data):
    service = Typefully()
    with web(service) as (origin, seen):
        with Port(BINS, LANE, "typefully", data, {"host.dialog.confirm": answers(0, 1, 1)}, origin) as port:
            session, view = port.open("view-scheduled", preferences=TYPEFULLY)
            deletes = lambda: [c[2] for c in seen if c[0] == "DELETE"]  # noqa: E731
            delete = action(view, "Delete Draft", items(view)[0])
            assert unchanged(port.act(session, delete)) and deletes() == []
            view = port.act(session, delete)
            assert deletes() == [f"{POSTS}/13"] and titles(view) == ["later"], view
            assert toast(view)[1] == "Draft deleted"
            service.fail = (("DELETE", "/2/drafts/12"), (400, {"error": {"message": f"No {SECRET}"}}))
            view = port.act(session, action(view, "Delete Draft"))
            assert toast(view) == ("failure", "Draft not deleted", "No [hidden]") and titles(view) == ["later"], view


def test_typefully_creates_a_thread_with_images(data):
    service = Typefully()
    picture = data / "Фото 1.PNG"
    picture.write_bytes(PNG)
    with web(service) as (origin, seen):
        effects = {"host.clipboard.read": lambda p: "из буфера" if p["format"] == "text"
                   else {"data": base64.b64encode(PNG).decode(), "mimeType": "image/png"}}
        with Port(BINS, LANE, "typefully", data / "own", effects, origin) as port:
            session, view = port.open("create-draft", preferences=TYPEFULLY)
            assert fields(view)["socialSetId"]["value"] == "2", "A personal set comes first"
            assert options(view, "platforms-2") == ["x", "linkedin"]
            assert fields(view)["platforms-2"]["defaultValue"] == ["x"]
            view = submit(port, session, view, "Create Draft")
            assert toast(view)[::2] == ("failure", "Write something or attach an image first"), view
            view = submit(port, session, view, "Paste from Clipboard", content="Первый 🎉")
            content = fields(view)["content"]
            assert content["value"] == "Первый 🎉\nиз буфера" and content["replacementBase"] == "Первый 🎉", content
            view = submit(port, session, view, "Attach Image from Clipboard", images=[str(picture)])
            images = fields(view)["images"]["value"]
            assert len(images) == 2 and Path(images[1]).read_bytes() == PNG, images
            assert fields(view)["content"]["defaultValue"].endswith("из буфера")
            typed = {"content": "Первый 🎉\n---\nвторой", "platforms-2": ["x", "linkedin"], "tags-2": ["news"],
                     "draftTitle": "Имя", "scratchpadText": "для себя", "shareOption": "yes"}
            service.fail = (("POST", "/2/drafts"), (422, {"error": {"message": "Invalid", "details": [
                {"message": f"too long {SECRET}"}]}}))
            view = submit(port, session, view, "Create Draft", **typed)
            assert toast(view) == ("failure", "Draft not created", "Invalid: too long [hidden]"), view
            for name, value in typed.items():
                assert fields(view)[name]["defaultValue"] == value, name
            assert fields(view)["images"]["defaultValue"] == images
            service.fail = None
            view = submit(port, session, view, "Create Draft")
            assert "Draft created" in markdown(view) and action(view, "Open Draft"), view
            bodies = sent(seen, "POST", POSTS)
            assert len(bodies) == 2 and bodies[1] == {
                "platforms": {
                    "x": {"enabled": True, "posts": [
                        {"text": "Первый 🎉", "media_ids": ["m1", "m1"]}, {"text": "второй"}]},
                    "linkedin": {"enabled": True, "posts": [
                        {"text": "Первый 🎉\n\nвторой", "media_ids": ["m1", "m1"]}]}},
                "draft_title": "Имя", "scratchpad_text": "для себя", "tags": ["news"], "share": True}, bodies[1]
            assert picture.exists() and not Path(images[1]).exists(), "Only the clipboard copy is removed"
            puts = [c for c in seen if c[0] == "PUT"]
            assert len(puts) == 4 and all(c[5] == PNG and not header(c, "authorization") for c in puts), puts
            assert not header(puts[0], "content-type"), puts[0]
            view = port.act(session, action(view, "Create Another Draft"))
            assert fields(view)["content"]["defaultValue"] == "" and fields(view)["images"]["defaultValue"] == []
            assert fields(view)["platforms-2"]["defaultValue"] == ["x", "linkedin"], "Platforms are remembered"
            view = port.act(session, fields(view)["socialSetId"]["actionId"], value="1")
            assert options(view, "platforms-1") == ["x"] and "platforms-2" not in fields(view)
            no_secret(data, view)


def test_typefully_publishes_once_after_confirmation(data):
    service = Typefully()
    with web(service) as (origin, seen):
        with Port(BINS, LANE, "typefully", data, {"host.dialog.confirm": answers(0, 1, 1, 1)}, origin) as port:
            session, view = port.open("create-draft", preferences=TYPEFULLY)
            view = port.act(session, fields(view)["publishOption"]["actionId"], value="now")
            assert unchanged(submit(port, session, view, "Create Draft", content="Привет"))
            assert sent(seen, "POST", POSTS) == [], "A declined question must not publish"
            question = calls(port, "host.dialog.confirm")[0]
            assert "right away" in question["message"] and "Анна 🎉 (@anna)" in question["message"], question
            view = submit(port, session, view, "Create Draft", content="Привет")
            assert [b["publish_at"] for b in sent(seen, "POST", POSTS)] == ["now"], view
            assert toast(view)[1] == "Post is being published"

            view = port.act(session, action(view, "Create Another Draft"))
            view = port.act(session, fields(view)["publishOption"]["actionId"], value="schedule")
            assert len(options(view, "scheduleTime")) == 96
            view = submit(port, session, view, "Create Draft", content="Привет", scheduleDate="2020-01-01")
            assert "has passed" in toast(view)[2] and fields(view)["scheduleDate"]["defaultValue"] == "2020-01-01"
            day = date.today() + timedelta(days=5)
            view = submit(port, session, view, "Create Draft", scheduleDate=str(day), scheduleTime="09:15")
            expected = datetime(day.year, day.month, day.day, 9, 15).astimezone(timezone.utc)
            assert sent(seen, "POST", POSTS)[1]["publish_at"] == expected.strftime("%Y-%m-%dT%H:%M:%SZ")
            assert "scheduled" in toast(view)[1]

            view = port.act(session, action(view, "Create Another Draft"))
            view = port.act(session, fields(view)["publishOption"]["actionId"], value="next-free-slot")
            service.fail = (("POST", "/2/drafts"), (502, "down"))
            view = submit(port, session, view, "Create Draft", content="Ещё")
            assert "may still have been saved" in toast(view)[2], view
            assert len(sent(seen, "POST", POSTS)) == 3 and fields(view)["content"]["defaultValue"] == "Ещё"


def test_typefully_social_sets(data):
    service = Typefully()
    with web(service) as (origin, _):
        with Port(BINS, LANE, "typefully", data, {}, origin) as port:
            session, view = port.open("social-sets", preferences=TYPEFULLY)
            assert titles(view, "List.Section") == ["Personal", "Studio"], view
            row = items(view)[1]
            view = port.act(session, action(view, "Set as Default", row))
            assert "Default" in json.dumps(items(view)[1]) and "Default" not in json.dumps(items(view)[0]["accessories"]
                                                                                          if "accessories" in items(view)[0] else "")
            view = port.act(session, action(view, "View Drafts Here", items(view)[0]))
            assert len(titles(view)) == 4, titles(view)
            view = dropdown(port, session, view, "error")
            assert items(view, "List.EmptyView")[0]["title"] == "No failed drafts"
            view = port.act(session, action(view, "Create Draft"))
            assert fields(view)["socialSetId"]["value"] == "2"
            view = back(port, session, view)
            assert items(view, "List.EmptyView"), "Back leads to the drafts"
            view = back(port, session, view)
            assert titles(view, "List.Section") == ["Personal", "Studio"]
            _, view = port.open("create-draft", preferences=TYPEFULLY)
            assert fields(view)["socialSetId"]["value"] == "1", "The default set is chosen"


def test_typefully_reports_problems(data):
    needs_setup(data, "typefully", ["create-draft", "drafts", "view-scheduled", "view-posted", "social-sets"])
    recovers(data, "typefully", "drafts", Typefully(), TYPEFULLY, "Запуск")
    with web(Typefully()) as (origin, _):
        effects = {"host.clipboard.read": RuntimeError("no image")}
        with Port(BINS, LANE, "typefully", data, effects, origin) as port:
            session, view = port.open("create-draft", preferences=TYPEFULLY)
            for title in ("Paste from Clipboard", "Attach Image from Clipboard"):
                reply = submit(port, session, view, title, content="x")
                assert unchanged(reply) and toast(reply)[0] == "failure", reply
            missing = str(data / "gone.png")
            for images, part in (([missing], "no longer there"), (["a.txt"], "is not a PNG")):
                view = submit(port, session, view, "Create Draft", images=images)
                assert part in toast(view)[2], view


if __name__ == "__main__":
    run(globals())
