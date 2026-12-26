"""Protocol tests for the developer-tools-09 lane. Run through tools/verify.py.

Everything happens in temporary folders with a temporary home folder and a PATH that holds only the
programs made here. Every service is a local server with test data, PM2's daemon is a socket of this
file, and VBoxManage a script that only writes down how it was started.
"""
from contextlib import contextmanager
from datetime import date, datetime, timedelta, timezone
import hashlib
import hmac
import io
import json
import os
from pathlib import Path
import re
import socket
import struct
import sys
from threading import Thread
import time
from urllib.parse import parse_qsl, quote, unquote
from uuid import uuid4
from xml.sax.saxutils import escape
import zipfile

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
WINDOWS = os.name == "nt"
WORKING = {method: True for method in (
    "host.shell.open", "host.shell.reveal", "host.shell.openWithApp", "host.clipboard.write", "host.settings.open",
    "host.window.visibility", "host.window.launchCommand", "host.notifications.show", "host.tray.set", "host.tray.remove")}


# --- helpers ----------------------------------------------------------------------------------

class Host(Port):
    """Remembers what each session shows. The ids of actions hold for one drawing only, so the
    helpers below look them up there, like a person who clicks on what is on screen now."""

    def request(self, method, **params):
        reply = super().request(method, **params)
        self.replies.append(reply)
        if isinstance(reply, dict) and "root" in reply:
            self.shows[params["sessionId"]] = reply
        return reply


class Site:
    """Canned answers by "METHOD host/path". An answer is JSON data, a finished (status, body), or
    a function of (query, body, headers) that returns one of these."""

    def __init__(self, table=None):
        self.table, self.down, self.calls = table or {}, None, []

    def __call__(self, method, host, path, query, headers, body):
        key = f"{method} {host}{unquote(path)}"
        query = dict(parse_qsl(query, keep_blank_values=True))
        headers = {name.lower(): value for name, value in headers.items()}
        try:
            sent = json.loads(body) if body else None
        except ValueError:
            sent = body.decode("utf-8", "replace")
        self.calls.append((key, query, sent, headers))
        if self.down:
            return self.down
        answer = self.table.get(key)
        if callable(answer):
            answer = answer(query, sent, headers)
        if answer is None:
            return 404, {"message": f"no {key}"}
        return answer if isinstance(answer, tuple) else (200, answer)

    def sent(self, start):
        return [call for call in self.calls if call[0].startswith(start)]


@contextmanager
def start(slug, data, site=None, effects=None, env=None, secrets=()):
    """A running extension. `port.say["response"]` answers its questions and `port.clip` is on the
    clipboard. Afterwards no secret may be in a view, in a host call or readable in a file."""
    data = Path(data).resolve()
    home, programs = data / "home", data / "bin"
    for folder in (home, programs):
        folder.mkdir(parents=True, exist_ok=True)
    with web(site or Site()) as (origin, _):
        port = Host(BINS, LANE, slug, data / "store", dict(WORKING))
        port.say, port.clip, port.replies, port.shows = {"response": 1}, "", [], {}
        port.effects |= {
            "host.dialog.confirm": lambda _: dict(port.say), "host.clipboard.read": lambda _: {"text": port.clip},
            "host.background.retain": lambda params: {"retained": True, "key": params["key"]}, "host.background.release": {"released": True},
            **(effects or {})}
        port.env = {name: os.environ[name] for name in ("SYSTEMROOT", "WINDIR", "TEMP", "TMP", "TMPDIR") if name in os.environ}
        port.env |= {"PATH": str(programs), "HOME": str(home), "USERPROFILE": str(home), "TEZBAR_PORT_FIXTURE_ORIGIN": origin, **(env or {})}
        with port:
            yield port
        shown = json.dumps([port.replies, port.calls], ensure_ascii=False)
        for secret in secrets:
            assert secret not in shown, f"{secret} was shown"
    for file in (data / "store").rglob("*"):
        if file.is_file():
            for secret in secrets:
                assert secret.encode() not in file.read_bytes(), f"{secret} is readable in {file.name}"


def called(port, method):
    return [params for name, params in port.calls if name == method]


def copied(port):
    return called(port, "host.clipboard.write")[-1]["text"]


def opened(port):
    return called(port, "host.shell.open")[-1]["target"]


def asked(port):
    """The questions so far."""
    return called(port, "host.dialog.confirm")


def item(view, title):
    found = [row for row in items(view) if row["title"] == title]
    assert found, f"No row {title!r} in {titles(view)}"
    return found[0]


def side(view, title):
    """The texts at the right edge of a row."""
    return [one["text"] if "text" in one else one["tag"]["value"] for one in item(view, title)["accessories"]]


def do(port, session, title, row=None, /, error=None, **values):
    view = port.shows[session]
    return port.act(session, action(view, title, item(view, row) if row else None), error=error, **values)


def offers(port, session, row=None):
    view = port.shows[session]
    return [one["title"] for one in view["actions"] if row is None or one["id"] in item(view, row)["actionIds"]]


def said(reply):
    """The notice that came with a reply."""
    return reply["effects"][0]["title"]


def fields(port, session):
    return {node["props"]["id"]: node for node in nodes(port.shows[session]["root"]) if node["type"].startswith("Form.") and node["props"].get("id")}


def filled(port, session, values):
    """All fields of the form, as the app sends them."""
    now = {name: node["props"].get("value", node["props"].get("defaultValue")) for name, node in fields(port, session).items()}
    unknown = set(values) - set(now)
    assert not unknown, f"no such field: {unknown} in {list(now)}"
    return {**now, **values}


def submit(port, session, title, error=None, **values):
    return do(port, session, title, error=error, **filled(port, session, values))


def change(port, session, field, value):
    """Changes a form field that answers at once."""
    return port.act(session, fields(port, session)[field]["props"]["actionId"], value=value)


def choose(port, session, value):
    """Uses the menu beside the search field."""
    root = port.shows[session]["root"]
    menu = next(node["props"] for node in nodes(root) if node["type"] == "List.Dropdown")
    values = [node["props"]["value"] for node in nodes(root) if node["type"] == "List.Dropdown.Item"]
    assert value in values, (value, values)
    return port.act(session, menu["actionId"], value=value)


def back(port, session):
    return port.act(session, port.shows[session]["root"]["props"]["backActionId"])


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def empty(view):
    found = items(view, "List.EmptyView")[0]
    return found["title"], found["description"]


def page(view):
    return view["root"]["props"]["markdown"].replace("\\", "")


def panel(view):
    """The labels and tags at the side of a Detail."""
    return {node["props"]["title"]: node["props"].get("text") or " ".join(child["props"]["text"] for child in node.get("children") or [])
            for node in nodes(view["root"]) if node["type"].endswith((".Label", ".TagList", ".Link"))}


def until(port, session, condition, what):
    """Serves the calls of work in the background until something happened."""
    for _ in range(300):
        if condition():
            return
        port.refresh(session)
        time.sleep(0.05)
    raise AssertionError(f"{what} did not happen")


def scripted(path):
    """A program that writes down its arguments and answers from a table: the arguments, then the
    output or a list of output, error output and exit code."""
    path.parent.mkdir(parents=True, exist_ok=True)
    log, store = path.with_suffix(".log"), path.with_suffix(".json")
    log.mkdir(exist_ok=True)
    store.write_text("{}", encoding="utf-8")
    code = f"""import json, os, sys, time
args = sys.argv[1:]
with open(os.path.join({str(log)!r}, f"{{time.time_ns():020d}}-{{os.getpid()}}"), "w", encoding="utf-8") as file:
    json.dump(dict(args=args, home=os.environ.get("PM2_HOME")), file)
with open({str(store)!r}, encoding="utf-8") as file:
    found = json.load(file).get(" ".join(args), ["", "no answer for " + ascii(args), 9])
out, err, code = [found, "", 0] if isinstance(found, str) else found
sys.stdout.buffer.write(out.encode())
sys.stderr.buffer.write(err.encode())
sys.exit(code)"""
    if not WINDOWS:
        path.write_text(f"#!{sys.executable}\n{code}", encoding="utf-8")
        path.chmod(0o755)
        return path
    from pip._vendor import distlib
    archive = io.BytesIO()
    with zipfile.ZipFile(archive, "w") as bundle:
        bundle.writestr("__main__.py", code)
    # The windowless kind: no console flashes up, and pipes still work.
    stub = Path(distlib.__file__).with_name("w64.exe").read_bytes()
    python = Path(sys.executable).with_name("pythonw.exe")
    path.with_name(path.name + ".exe").write_bytes(stub + f'#!"{python}"\r\n'.encode() + archive.getvalue())
    return path


def table(path, answers):
    path.with_suffix(".json").write_text(json.dumps(answers), encoding="utf-8")


def starts(path):
    """Every start so far."""
    return [json.loads(file.read_text(encoding="utf-8")) for file in sorted(path.with_suffix(".log").iterdir())]


# --- big-o, android-versions, position-size-calculator -----------------------------------------

def test_big_o(data):
    with start("big-o", data) as p:
        s, view = p.open("big-o")
        assert titles(view) == ["O(1)", "O(log n)", "O(n)", "O(n log n)", "O(n^2)", "O(2^n)", "O(n!)"]
        assert side(view, "O(n!)") == ["Worst"]
        do(p, s, "Copy", "O(n log n)")
        assert copied(p) == "O(n log n)"
        assert titles(p.search(s, "factorial")) == ["O(n!)"]
        assert empty(p.search(s, "ВРЕМЯ 🚀" + "x" * 5000))[0] == "No Results"
        assert len(titles(p.search(s, ""))) == 7


def test_android_versions(data):
    with start("android-versions", data) as p:
        s, view = p.open("search-android-version")
        assert len(titles(view)) == 17 and view["root"]["props"]["isShowingDetail"]
        assert titles(p.search(s, "api 33")) == ["Android 13"]
        assert titles(p.search(s, "SNOW cone")) == ["Android 12L", "Android 12"]
        do(p, s, "Copy Version Info", "Android 12L")
        assert copied(p) == "Android 12L (API Level: 32) - Snow Cone"
        do(p, s, "Open in Browser", "Android 12L")
        assert opened(p) == "https://developer.android.com/about/versions/12/12L"
        assert empty(p.search(s, "Мороженое"))[0] == "No Results"


def test_position_size(data):
    with start("position-size-calculator", data) as p:
        s, view = p.open("index")
        assert list(fields(p, s)) == ["mode", "entry", "slPrice", "targetPrice"]
        submit(p, s, "Calculate", error="Required")
        assert fields(p, s)["entry"]["props"]["error"] == "Required"
        submit(p, s, "Calculate", error="SL must be below Entry", entry="98", slPrice="100", targetPrice="105")
        assert fields(p, s)["slPrice"]["props"]["defaultValue"] == "100"
        view = submit(p, s, "Calculate", entry="100.5", slPrice="98", targetPrice="105")
        shown = {row["title"]: row["accessories"][0]["text"] for row in items(view)}
        # The values that the original prints for the same input.
        assert shown == {
            "Mode": "Fixed Price", "Capital": "$200,000.00", "Risk Amount": "$2,000.00", "Entry Price": "100.50", "Stop Loss": "98.00 (-2.49%)", "Target": "105.00 (4.48%)",
            "Risk / Share": "2.50", "Quantity (Position Size)": "800", "Investment (Exposure)": "$80,400.00 (40.20%)", "Potential Reward": "$3,600.00", "Reward/Risk Ratio": "1.80"}
        do(p, s, "Copy Quantity (Position Size)", "Quantity (Position Size)")
        assert copied(p) == "800"
        do(p, s, "Copy All Results", "Mode")
        assert copied(p).startswith("Mode: Fixed Price\nCapital: $200,000.00\n") and "Reward/Risk Ratio: 1.8" in copied(p)
        assert titles(p.search(s, "risk")) == ["Risk Amount", "Risk / Share", "Reward/Risk Ratio"]
        back(p, s)
        assert fields(p, s)["entry"]["props"]["defaultValue"] == "100.5"
        change(p, s, "mode", "Fixed Risk")
        assert list(fields(p, s)) == ["mode", "entry", "slPrice", "fixedRiskAmt", "rrr"]
        assert fields(p, s)["fixedRiskAmt"]["props"]["defaultValue"] == "2000"
        submit(p, s, "Calculate", error="exceeds Capital", entry="100.5", slPrice="98", fixedRiskAmt="200000.01", rrr="2")
        view = submit(p, s, "Calculate", entry="100.5", slPrice="98", fixedRiskAmt="1500", rrr="2")
        assert side(view, "Quantity (Position Size)") == ["600"] and side(view, "Target") == ["105.50 (4.98%)"]
        # A setting that cannot be used is named, and the way to it is in the form.
        s, _ = p.open("index", preferences={"capital": "сто", "currencyCode": "RUB"})
        submit(p, s, "Calculate", error="Invalid Preference: Capital", entry="2", slPrice="1", targetPrice="3")
        do(p, s, "Open Settings")
        assert called(p, "host.settings.open") == [{"section": "extensions"}]


# --- virtualbox-power-switch ---------------------------------------------------------------------

def test_virtualbox(data):
    one, two = "8b8dfa5e-1f0c-4d4a-9f0e-0c9b0e1f2a3b", "11111111-2222-3333-4444-555555555555"
    manager = data.resolve() / "bin" / "VBoxManage"
    both = f'"Тест {{old}} 🚀" {{{one}}}\n"--delete" {{{two}}}\n'

    def changes():
        return [started["args"] for started in starts(manager) if started["args"][0] != "list"]

    with start("virtualbox-power-switch", data) as p:
        s, view = p.open("index")
        assert empty(view)[0] == "VirtualBox Not Found"
        scripted(manager)
        table(manager, {"list vms": ["", "VBoxManage: error: The service is broken", 1]})
        view = do(p, s, "Refresh")
        assert "The service is broken" in " ".join(empty(view))
        good = {"list vms": both, "list runningvms": f'"--delete" {{{two}}}\n'}
        table(manager, good)
        view = do(p, s, "Refresh")
        assert titles(view) == ["Тест {old} 🚀", "--delete"]
        assert side(view, "--delete") == ["Running"] and side(view, "Тест {old} 🚀") == ["Not Running"]
        assert "Turn Off" not in offers(p, s, "Тест {old} 🚀") and "Turn On" not in offers(p, s, "--delete")
        # Asked first; "no" starts nothing.
        p.say["response"] = 0
        do(p, s, "Turn Off", "--delete")
        do(p, s, "Delete VM", "Тест {old} 🚀")
        assert changes() == [] and "--delete" in asked(p)[0]["message"]
        assert "disk" in asked(p)[1]["message"] and "Тест {old} 🚀" in asked(p)[1]["message"]
        p.say["response"] = 1
        table(manager, {**good, f"startvm {one}": "started", "list runningvms": f'"x" {{{one}}}\n'})
        view = do(p, s, "Turn On", "Тест {old} 🚀")
        assert "Тест {old} 🚀" in said(view) and side(view, "Тест {old} 🚀") == ["Running"]
        assert changes() == [["startvm", one]] and len(asked(p)) == 2
        do(p, s, "Delete VM", "--delete", error="no answer for")
        assert changes() == [["startvm", one], ["unregistervm", two, "--delete"]]
        table(manager, {"list vms": f'"Тест" {{{one}}}\n', "list runningvms": f'"Тест" {{{one}}}\n', f"unregistervm {two} --delete": "", f"controlvm {one} poweroff": ""})
        view = do(p, s, "Delete VM", "--delete")
        assert titles(view) == ["Тест"] and "--delete" in said(view)
        do(p, s, "Turn Off", "Тест")
        assert changes()[-1] == ["controlvm", one, "poweroff"] and len(changes()) == 4


# --- envoyer -------------------------------------------------------------------------------------

def test_envoyer(data):
    project = {"id": 7, "name": "Сайт", "branch": "main", "status": "finished", "last_deployment_id": 70, "last_deployment_timestamp": "2 days ago",
               "last_deployment_author": "Аня", "deployment_started_at": "", "token": "hook-secret"}
    deployments = "POST envoyer.io/api/projects/7/deployments"
    site = Site({"GET envoyer.io/api/projects": {"projects": [project, {"id": 8, "name": "Other"}]},
                 "GET envoyer.io/api/projects/7": lambda *_: {"project": project}, deployments: (200, "")})
    key = {"envoyer_api_key": "key-3f9a"}
    with start("envoyer", data, site, secrets=["key-3f9a", "hook-secret"]) as p:
        s, view = p.open("index")
        assert empty(view)[0] == "API Key Needed" and not site.calls
        do(p, s, "Open Settings")
        assert called(p, "host.settings.open")
        site.down = 401, {"message": "Unauthenticated."}
        s, view = p.open("index", preferences=key)
        assert empty(view)[0] == "Not Signed In"
        site.down = None
        view = do(p, s, "Refresh")
        assert titles(view) == ["Сайт", "Other"] and site.calls[-1][3]["authorization"] == "Bearer key-3f9a"
        do(p, s, "Open in Browser", "Сайт")
        assert opened(p) == "https://envoyer.io/projects/7"
        assert titles(p.search(s, "САЙТ")) == ["Сайт"]
        view = do(p, s, "Show Details", "Сайт")
        assert titles(view) == ["Overview", "View Last Deployment", "Start New Deployment"]
        assert side(view, "View Last Deployment") == ["Last deployed 2 days ago by Аня"]
        do(p, s, "Open in Browser", "View Last Deployment")
        assert opened(p) == "https://envoyer.io/projects/7/deployments/70"
        # Nothing to poll before a deployment.
        before = len(site.calls)
        p.refresh(s)
        assert len(site.calls) == before
        p.say["response"] = 0
        do(p, s, "Start New Deployment", "Start New Deployment")
        assert site.sent("POST") == [] and "Сайт" in asked(p)[0]["message"] and "main" in asked(p)[0]["message"]
        p.say["response"] = 1
        site.table[deployments] = 503, "busy"
        do(p, s, "Start New Deployment", "Start New Deployment", error="Service Trouble")
        assert len(site.sent("POST")) == 1, "a deployment is not repeated"
        site.table[deployments] = 200, ""
        reply = do(p, s, "Start New Deployment", "Start New Deployment")
        assert said(reply) == "New Deployment Started: Сайт" and len(site.sent("POST")) == 2
        assert opened(p) == "https://envoyer.io/projects/7" and called(p, "host.window.visibility") == [{"visible": False}]
        # The project is watched until the deployment shows, and no longer.
        p.refresh(s)
        project |= {"last_deployment_id": 71, "status": "deploying", "deployment_started_at": datetime.now(timezone.utc).isoformat()}
        view = p.refresh(s)
        assert titles(view) == ["Overview", "View Current Deployment"] and side(view, "View Current Deployment")[0].endswith("ago by Аня")
        before = len(site.calls)
        p.refresh(s)
        assert len(site.calls) == before and len(site.sent("POST")) == 2
        project["status"], count = "finished", len(called(p, "host.shell.open"))
        s, view = p.open("index", preferences={**key, "open_on_deploy": False})
        do(p, s, "Show Details", "Сайт")
        do(p, s, "Start New Deployment", "Start New Deployment")
        assert len(site.sent("POST")) == 3 and len(called(p, "host.shell.open")) == count


# --- neon ----------------------------------------------------------------------------------------

NEON = "console.neon.tech/api/v2"


def test_neon_projects(data):
    def project(number, name):
        return {"id": f"p-{number}", "name": name, "region_id": "aws-eu-central-1", "synthetic_storage_size": 29_630_000, "pg_version": 17, "settings": {"enable_logical_replication": False}}

    pages = {None: ([project(1, "Магазин")], "p-1"), "p-1": ([project(2, "Blog")], "p-2"), "p-2": ([], None)}

    def projects(query, *_):
        found, cursor = pages[query.get("cursor")]
        return {"projects": found, "pagination": {"cursor": cursor} if cursor else {}}

    branch = f"GET {NEON}/projects/p-1/branches/br-1"
    site = Site({
        f"GET {NEON}/projects": projects,
        f"GET {NEON}/projects/p-1/branches": {"branches": [{"id": "br-1", "name": "main", "default": True, "current_state": "ready", "logical_size": 31_000_000}]},
        f"GET {NEON}/projects/p-1/operations": {"operations": [{"id": "op", "action": "start_compute", "endpoint_id": "ep-1", "total_duration_ms": 120, "updated_at": "2026-06-10T12:00:00Z"}]},
        f"{branch}/roles": {"roles": [{"name": "owner", "protected": False, "password": "role-password"}]},
        f"{branch}/databases": {"databases": [{"id": 5, "name": "shop db", "owner_name": "owner"}]},
        f"{branch}/endpoints": {"endpoints": [{"id": "ep-1", "autoscaling_limit_max_cu": 0.25, "last_active": "2026-06-10T12:00:00Z"}]},
        f"{branch}/schema": lambda query, *_: {"sql": "CREATE TABLE \"заказы\" ();\n```"} if query["db_name"] == "shop db" else None,
        f"GET {NEON}/regions": {"regions": [{"region_id": "aws-eu-central-1", "name": "Frankfurt", "default": True}, {"region_id": "azure-eastus2", "name": "Virginia"}]},
        f"POST {NEON}/projects": {"project": {"id": "p-3", "name": "New"}, "connection_uris": [{"connection_uri": "postgres://u:db-password@h"}]},
        f"PATCH {NEON}/projects/p-1": {"project": {}}, f"DELETE {NEON}/projects/p-1": {"project": {}},
        f"PATCH {NEON}/projects/p-1/branches/br-1/databases/shop db": {"database": {}},
    })
    with start("neon", data, site, secrets=["napi_key", "role-password", "db-password"]) as p:
        s, view = p.open("list-projects")
        assert empty(view)[0] == "API Key Needed" and not site.calls
        site.down = 503, "busy"
        s, view = p.open("list-projects", preferences={"api_key": "napi_key"})
        assert empty(view)[0] == "Service Trouble"
        site.down = None
        view = do(p, s, "Refresh")
        assert titles(view) == ["Магазин", "Blog"] and side(view, "Blog") == ["29.63 MB", "Postgres 17"]
        assert all(call[3]["authorization"] == "Bearer napi_key" for call in site.calls)
        do(p, s, "Open in Neon", "Blog")
        assert opened(p) == "https://console.neon.tech/app/projects/p-2"
        # Branches and what is inside.
        view = do(p, s, "View Project Branches", "Магазин")
        assert side(view, "main") == ["IDLE", "31.00 MB"] and item(view, "main")["subtitle"] == "DEFAULT"
        view = do(p, s, "View Roles & Databases", "main")
        assert titles(view) == ["owner", "shop db"] and side(view, "shop db") == ["Owner: owner"]
        view = do(p, s, "View Schema", "shop db")
        assert "CREATE TABLE \"заказы\"" in page(view)
        do(p, s, "Copy Schema")
        assert copied(p) == "CREATE TABLE \"заказы\" ();\n```"
        back(p, s)
        do(p, s, "Update Database", "shop db")
        submit(p, s, "Update Database", error="required", name=" ")
        view = submit(p, s, "Update Database", name="shop", owner_name="owner")
        assert site.sent("PATCH")[-1][2] == {"database": {"name": "shop", "owner_name": "owner"}} and "shop" in said(view)
        back(p, s)
        view = do(p, s, "View Compute Endpoints", "main")
        assert side(view, "ep-1")[0] == "0.25 CU"
        do(p, s, "Copy ID", "ep-1")
        assert copied(p) == "ep-1"
        back(p, s)
        back(p, s)
        view = do(p, s, "Monitoring", "Магазин")
        assert side(view, "start_compute")[0] == "Duration: 120 ms"
        back(p, s)
        # Update: logical replication cannot be turned off again, so it asks.
        do(p, s, "Update Project", "Магазин")
        submit(p, s, "Update Project", name="Лавка")
        assert site.sent("PATCH")[-1][2] == {"project": {"name": "Лавка"}} and not asked(p)
        do(p, s, "Update Project", "Магазин")
        p.say["response"] = 0
        count = len(site.sent("PATCH"))
        submit(p, s, "Update Project", enable_logical_replication=True)
        assert len(site.sent("PATCH")) == count and "restart" in asked(p)[-1]["message"]
        p.say["response"] = 1
        submit(p, s, "Update Project", enable_logical_replication=True)
        assert site.sent("PATCH")[-1][2]["project"]["settings"] == {"enable_logical_replication": True}
        # Create.
        do(p, s, "Create Project", "Blog")
        assert fields(p, s)["region_id"]["props"]["defaultValue"] == "aws-eu-central-1"
        submit(p, s, "Create Project", pg_version="18", region_id="azure-eastus2")
        assert [call[2] for call in site.sent("POST")] == [{"project": {"pg_version": 18, "region_id": "azure-eastus2"}}]
        # Delete: asks with the name, is sent once.
        p.say["response"] = 0
        do(p, s, "Delete Project", "Магазин")
        assert not site.sent("DELETE") and all(word in asked(p)[-1]["message"] for word in ("Магазин", "p-1"))
        p.say["response"] = 1
        site.table[f"DELETE {NEON}/projects/p-1"] = 500, {"message": "internal"}
        do(p, s, "Delete Project", "Магазин", error="internal")
        assert len(site.sent("DELETE")) == 1
        site.table[f"DELETE {NEON}/projects/p-1"] = {"project": {}}
        assert "Магазин" in said(do(p, s, "Delete Project", "Магазин")) and len(site.sent("DELETE")) == 2


def test_neon_keys(data):
    keys = [{"id": 4, "name": "CI", "created_by": {"name": "Ада"}, "created_at": "2026-06-10T12:00:00Z", "last_used_at": None}]
    site = Site({f"GET {NEON}/api_keys": lambda *_: keys, f"POST {NEON}/api_keys": {"id": 5, "name": "Новый", "key": "napi_created_once"}, f"DELETE {NEON}/api_keys/4": {"id": 4}})
    with start("neon", data, site, secrets=["napi_key"]) as p:
        s, view = p.open("list-api-keys", preferences={"api_key": "napi_key"})
        assert "Ада" in side(view, "CI")[0]
        do(p, s, "Create API Key", "CI")
        submit(p, s, "Create", error="required")
        submit(p, s, "Create", key_name="Новый")
        assert [call[2] for call in site.sent("POST")] == [{"key_name": "Новый"}] and copied(p) == "napi_created_once"
        assert "napi_created_once" not in json.dumps(p.replies), "a new key is on the clipboard only"
        assert not any(b"napi_created_once" in file.read_bytes() for file in data.rglob("*") if file.is_file())
        p.say["response"] = 0
        do(p, s, "Revoke API Key", "CI")
        assert not site.sent("DELETE") and "CI" in asked(p)[0]["message"]
        p.say["response"] = 1
        do(p, s, "Revoke API Key", "CI")
        assert len(site.sent("DELETE")) == 1
        keys.clear()
        assert empty(do(p, s, "Refresh"))[0] == "No API Keys"
        site.table[f"GET {NEON}/api_keys"] = 200, "<html>"
        assert empty(do(p, s, "Refresh"))[0] == "Unreadable Answer"


# --- pm2 -----------------------------------------------------------------------------------------

class Daemon:
    """Speaks the protocol of PM2's daemon on its socket. `answer(method, argument)` gives the
    result, or a text as an error."""

    def __init__(self, data):
        self.folder, self.calls, self.answer = data / "p", [], lambda *_: []
        self.folder.mkdir()
        self.pipe = rf"\\.\pipe\tezbar-{uuid4()}" if WINDOWS else None

    def begin(self):
        if WINDOWS:
            from multiprocessing.connection import Listener
            self.door = Listener(self.pipe, family="AF_PIPE")
        else:
            self.door = socket.socket(socket.AF_UNIX)
            self.door.bind(str(self.folder / "rpc.sock"))
            self.door.listen()
        Thread(target=self._serve, daemon=True).start()

    def _serve(self):
        while True:
            try:
                guest = self.door.accept() if WINDOWS else self.door.accept()[0]
                self._talk(guest)
                guest.close()
            except (EOFError, OSError):
                # A guest that only looked whether somebody is there.
                continue

    def _talk(self, guest):
        request = b""
        while len(request) < 5 or len(request) < self._length(request):
            part = guest.recv_bytes() if WINDOWS else guest.recv(65536)
            if not part:
                return
            request += part
        assert request[0] == 0x12
        (size,) = struct.unpack(">I", request[1:5])
        call, mark = json.loads(request[7:5 + size]), request[5 + size + 4:]
        argument = call["args"][0] if call["args"] else None
        self.calls.append((call["method"], argument))
        found = self.answer(call["method"], argument)
        body = {"error": found} if isinstance(found, str) else {"args": [found]}
        parts = [b"j:" + json.dumps(body, ensure_ascii=False).encode(), mark]
        reply = b"\x12" + b"".join(struct.pack(">I", len(part)) + part for part in parts)
        if WINDOWS:
            guest.send_bytes(reply)
            guest.recv_bytes()  # ends when the guest has read it and leaves
        else:
            guest.sendall(reply)

    @staticmethod
    def _length(request):
        (size,) = struct.unpack(">I", request[1:5])
        if len(request) < 9 + size:
            return 9 + size
        return 9 + size + struct.unpack(">I", request[5 + size:9 + size])[0]

    def made(self):
        return [call for call in self.calls if call[0] not in ("getMonitorData", "ping")]


def test_pm2(data):
    daemon = Daemon(data.resolve())
    now = int(time.time() * 1000)
    processes = [
        {"pm_id": 0, "pid": 321, "name": "сайт 🚀", "monit": {"cpu": 1.5, "memory": 50_000_000},
         "pm2_env": {"status": "online", "namespace": "default", "version": "1.2.3", "exec_mode": "fork_mode", "pm_uptime": now - 7_300_000, "username": "ada", "watch": False, "DB_PASSWORD": "db-secret"}},
        {"pm_id": 1, "pid": 0, "name": "worker", "monit": {}, "pm2_env": {"status": "stopped"}}]

    def answer(method, _):
        return processes if method == "getMonitorData" else {"success": True}

    daemon.answer = answer
    env = {"TEZBAR_W17_PM2_PIPE": daemon.pipe} if WINDOWS else {}
    node = data.resolve() / "node" / "bin" / "node"
    preferences = {"pm2Home": str(daemon.folder), "nodePath": str(node) + (".exe" if WINDOWS else "")}
    with start("pm2", data, env=env, secrets=["db-secret"]) as p:
        p.open("api", error="does not hand those over")
        s, view = p.open("main", preferences=preferences)
        assert empty(view)[0] == "PM2 Is Not Running"
        daemon.begin()
        view = do(p, s, "Refresh")
        assert titles(view) == ["сайт 🚀", "worker"] and side(view, "сайт 🚀")[0] == "online"
        view = do(p, s, "Toggle Detail", "worker")
        assert view["root"]["props"]["isShowingDetail"]
        seen = json.dumps(view, ensure_ascii=False)
        assert all(word in seen for word in ("fork_mode", "1.2.3", "ada"))
        assert "Start" not in offers(p, s, "сайт 🚀") and "Stop" not in offers(p, s, "worker")
        # Starting and restarting is sent once and without a question, ending asks.
        do(p, s, "Start", "worker")
        do(p, s, "Restart", "сайт 🚀")
        do(p, s, "Reload", "сайт 🚀")
        names = [method for method, _ in daemon.made()]
        assert names == ["restartProcessId", "restartProcessId", "reloadProcessId"] and not asked(p), daemon.made()
        assert [given["id"] for _, given in daemon.made()] == [1, 0, 0]
        p.say["response"] = 0
        do(p, s, "Stop", "сайт 🚀")
        do(p, s, "Delete", "worker")
        assert len(daemon.made()) == 3 and "сайт 🚀" in asked(p)[0]["message"] and "worker" in asked(p)[1]["message"]
        p.say["response"] = 1
        do(p, s, "Stop", "сайт 🚀")
        assert daemon.made()[3:] == [("stopProcessId", 0)]
        daemon.answer = lambda method, given: "process not found" if method == "deleteProcessId" else answer(method, given)
        do(p, s, "Delete", "worker", error="process not found")
        daemon.answer = answer
        do(p, s, "Delete", "worker")
        assert daemon.made()[4:] == [("deleteProcessId", 1)] * 2
        assert titles(p.search(s, "WORK")) == ["worker"]
        p.search(s, "")
        # The example goes through the pm2 program beside the chosen Node.js.
        do(p, s, "Start Example Process", "worker", error="Not Found")
        scripted(node)
        do(p, s, "Start Example Process", "worker", error="Not Found")
        program = node.parent / "node_modules" / "pm2" / "bin" / "pm2"
        program.parent.mkdir(parents=True)
        program.write_text("")
        do(p, s, "Start Example Process", "worker", error="no answer for")
        args = starts(node)[0]["args"]
        assert args[:2] == [str(program), "start"] and args[3:] == ["--name", "raycast-pm2-example"] and starts(node)[0]["home"] == str(daemon.folder)
        assert Path(args[2]).is_file() and ("ping" in [method for method, _ in daemon.calls])
        table(node, {" ".join(args): "started"})
        processes.append({"pm_id": 2, "name": "raycast-pm2-example", "pm2_env": {"status": "online"}})
        view = do(p, s, "Start Example Process", "worker")
        assert [started["args"] for started in starts(node)] == [args] * 2 and "raycast-pm2-example" in titles(view)


# --- moco ----------------------------------------------------------------------------------------

class Moco:
    """An account with projects and activities that behaves like MOCO: one timer at a time, and the
    time of a timer is booked when it stops."""

    projects = [
        {"id": 1, "name": "Сайт", "active": True, "customer": {"id": 7, "name": "Acme"}, "contract": {"active": True},
         "tasks": [{"id": 11, "name": "Дизайн", "active": True}, {"id": 12, "name": "Code", "active": True}, {"id": 13, "name": "Old", "active": False}]},
        {"id": 2, "name": "App 🚀", "active": True, "customer": {"id": 8, "name": "Zeta"}, "contract": {"active": True}, "tasks": [{"id": 21, "name": "Support", "active": True}]}]

    def __init__(self):
        self.calls, self.down, self.locked, self.activities, self.next = [], None, False, [], 100

    def add(self, project, task, seconds=0, started=None, day=None, text="Работа"):
        self.next += 1
        owner = next(one for one in self.projects if one["id"] == project)
        name = next(one["name"] for one in owner["tasks"] if one["id"] == task)
        stamp = f"2026-01-01T00:00:{self.next - 100:02d}Z"
        self.activities.append({"id": self.next, "date": str(day or date.today()), "seconds": seconds, "description": text, "timer_started_at": started, "created_at": stamp, "updated_at": stamp,
                                "project": {"id": project, "name": owner["name"]}, "task": {"id": task, "name": name}})
        return self.activities[-1]

    def stop(self, one):
        if one["timer_started_at"]:
            one["seconds"] += int((datetime.now(timezone.utc) - datetime.fromisoformat(one["timer_started_at"])).total_seconds())
            one["timer_started_at"] = None

    def run(self, one):
        for other in self.activities:
            self.stop(other)
        one["timer_started_at"] = datetime.now(timezone.utc).isoformat()

    def __call__(self, method, host, path, query, headers, body):
        assert host == "firm.mocoapp.com" and path.startswith("/api/v1/"), (host, path)
        assert headers.get("Authorization", headers.get("authorization")) == "Token token=moco-secret"
        path, query, sent = path.removeprefix("/api/v1/"), dict(parse_qsl(query)), json.loads(body) if body else None
        if method != "GET":
            self.calls.append((method, path, sent))
        if self.down:
            return self.down
        if path == "session":
            return 200, {"id": 5}
        if path == "projects/assigned":
            return 200, self.projects
        if path == "activities" and method == "GET":
            return 200, [one for one in self.activities if query.get("from", "") <= one["date"] <= query.get("to", "9") and query.get("project_id") in (None, str(one["project"]["id"]))]
        if path == "activities":
            one = self.add(sent["project_id"], sent["task_id"], sent.get("seconds", 0), day=sent["date"], text=sent["description"])
            if sent.get("hours") == "":
                self.run(one)
            return 200, one
        number, _, verb = path.removeprefix("activities/").partition("/")
        one = next(one for one in self.activities if str(one["id"]) == number)
        if verb == "start_timer":
            self.run(one)
        elif verb == "stop_timer":
            self.stop(one)
        elif method == "PUT":
            if self.locked:
                return 422, {"message": "locked"}
            assert not ("seconds" in sent and one["timer_started_at"]), "MOCO keeps the time of a running timer"
            one |= sent
        elif method == "DELETE":
            self.activities.remove(one)
            return 204, ""
        return 200, one


MOCO = {"apikey": "moco-secret", "url_prefix": "firm"}


def ago(**time_ago):
    return (datetime.now(timezone.utc) - timedelta(**time_ago)).isoformat()


def test_moco_bookings(data):
    site = Moco()
    with start("moco", data, site, secrets=["moco-secret"]) as p:
        s, view = p.open("moco")
        assert "Open Settings" in offers(p, s) and not site.calls
        do(p, s, "Open Settings")
        s, view = p.open("moco", preferences=MOCO)
        assert titles(view) == ["Сайт", "App 🚀"]
        # Marks of projects.
        view = do(p, s, "Add Project to Favorites", "App 🚀")
        assert titles(view)[0] == "App 🚀"
        view = do(p, s, "Hide Project", "Сайт")
        assert titles(view) == ["App 🚀"]
        assert sorted(titles(do(p, s, "Show Hidden Projects", "App 🚀"))) == ["App 🚀", "Сайт"]
        do(p, s, "Unhide Project", "Сайт")
        # A booking, checked before it is sent and sent once.
        view = do(p, s, "Select Task", "Сайт")
        assert titles(view) == ["Дизайн", "Code"]
        do(p, s, "New Activity", "Дизайн")
        save = "Start Timer or Log Work"
        yesterday = str(date.today() - timedelta(days=1))
        submit(p, s, save, error="Check the Form", hours="1:30", description="")
        submit(p, s, save, error="Check the Form", hours="1:75", description="x")
        submit(p, s, save, error="Check the Form", date=yesterday, hours="", description="x")
        assert site.calls == []
        site.down = 500, {"message": "oops"}
        submit(p, s, save, error="Service Trouble", date=yesterday, hours="1:30", description="Эскиз")
        assert len(site.calls) == 1, "a booking is not repeated"
        site.down = None
        submit(p, s, save, date=yesterday, hours="1:30", description="Эскиз")
        assert site.calls[1:] == [("POST", "activities", {"date": yesterday, "description": "Эскиз", "project_id": 1, "task_id": 11, "seconds": 5400})]
        assert site.activities[0]["seconds"] == 5400


def test_moco_today(data):
    site = Moco()
    # Runs since yesterday, across midnight.
    timer = site.add(1, 12, seconds=600, started=ago(hours=26), day=date.today() - timedelta(days=1), text="Ночь")
    support = site.add(2, 21, seconds=90_059, text="Почта")
    site.add(1, 11, seconds=10, day=date.today() - timedelta(days=1))
    with start("moco", data, site, secrets=["moco-secret"]) as p:
        s, view = p.open("moco_today", preferences=MOCO)
        assert {"Code", "Support"} <= set(titles(view)) and "Дизайн" not in titles(view)
        assert "26:10" in side(view, "Code")[0] and "25:00" in side(view, "Support")[0]
        assert "Delete Activity" not in offers(p, s, "Code")
        # A new time for the running timer: stopped, changed, started again.
        do(p, s, "Edit Activity", "Code")
        submit(p, s, "Save", time="26:00", description="Ночь и утро")
        name = f"activities/{timer['id']}"
        assert [call[:2] for call in site.calls] == [("PATCH", f"{name}/stop_timer"), ("PUT", name), ("PATCH", f"{name}/start_timer")]
        assert site.calls[1][2] == {"description": "Ночь и утро", "seconds": 93_600} and timer["timer_started_at"]
        # An untouched time is not sent, so the seconds stay, and the timer goes on.
        site.calls.clear()
        do(p, s, "Edit Activity", "Code")
        submit(p, s, "Save", description="Только текст")
        assert site.calls == [("PUT", name, {"description": "Только текст"})] and timer["timer_started_at"]
        # The change fails: the timer runs on all the same.
        site.calls.clear()
        site.locked = True
        do(p, s, "Edit Activity", "Code")
        submit(p, s, "Save", error="locked", time="1:00")
        site.locked = False
        assert [call[1] for call in site.calls] == [f"{name}/stop_timer", name, f"{name}/start_timer"] and timer["timer_started_at"]
        back(p, s)
        site.calls.clear()
        do(p, s, "Stop Timer", "Code")
        assert [call[:2] for call in site.calls] == [("PATCH", f"{name}/stop_timer")] and not timer["timer_started_at"]
        # Delete asks with what is there now.
        support["description"] = "Новый текст"
        p.say["response"] = 0
        do(p, s, "Delete Activity", "Support")
        assert len(site.calls) == 1 and "Новый текст" in asked(p)[0]["message"] and "25:00" in asked(p)[0]["message"]
        p.say["response"] = 1
        site.run(support)
        do(p, s, "Delete Activity", "Support", error="Timer")
        site.stop(support)
        view = do(p, s, "Delete Activity", "Support")
        assert "Support" not in titles(view) and site.calls[-1][0] == "DELETE" and len(site.activities) == 2
        # The list follows by itself, and one missed answer does not take it away.
        site.add(1, 12)
        assert "Code" in titles(p.refresh(s))
        site.down = 401, {}
        p.refresh(s)
        assert "Code" in titles(p.shows[s])
        assert "Not Signed In" in json.dumps(do(p, s, "Refresh"))
        site.down = None
        assert "Code" in titles(do(p, s, "Refresh"))


def test_moco_timers(data):
    site = Moco()
    with start("moco", data, site, secrets=["moco-secret"]) as p:
        s, view = p.open("edit_timer", preferences=MOCO)
        assert not fields(p, s) and not site.calls
        s, view = p.open("start_timer", preferences=MOCO)

        def tasks():
            return [child["props"]["title"] for child in fields(p, s)["task"]["children"]]

        assert tasks() == ["Дизайн", "Code"]
        change(p, s, "project", "2")
        assert tasks() == ["Support"]
        # The task of the project before is not booked on the new one.
        save = "Start Timer or Log Work"
        submit(p, s, save, error="Check the Form", project="2", task="11", description="Привет 🚀")
        assert not site.calls
        submit(p, s, save, project="2", task="21", description="Привет 🚀")
        assert site.calls == [("POST", "activities", {"date": str(date.today()), "description": "Привет 🚀", "project_id": 2, "task_id": 21, "hours": ""})]
        assert site.activities[0]["timer_started_at"]
        s, view = p.open("edit_timer", preferences=MOCO)
        assert fields(p, s)["description"]["props"]["defaultValue"] == "Привет 🚀"
        submit(p, s, "Save", description="Готово")
        assert site.activities[0]["description"] == "Готово" and site.activities[0]["timer_started_at"]


def menu(p):
    return called(p, "host.tray.set")[-1]


def entry(p, *path):
    """The id of an entry of the menu by the starts of its titles."""
    rows, found = menu(p)["items"], None
    for title in path:
        found = next((row for row in rows if row.get("title", "").startswith(title)), None)
        assert found, f"No {title!r} in {[row.get('title') for row in rows]}"
        rows = found.get("items", [])
    return found["id"]


def click(p, *path):
    p.request("background.event", resourceId="moco_menu_bar", actionId=entry(p, *path))


def test_moco_menu_bar(data):
    site = Moco()
    site.add(1, 12, seconds=3_900, started=ago(seconds=1), text="Код")
    site.add(2, 21, seconds=600)
    with start("moco", data, site, secrets=["moco-secret"]) as p:
        _, reply = p.open("moco_menu_bar", preferences=MOCO)
        assert reply["mode"] == "no-view" and called(p, "host.background.retain")
        assert menu(p)["title"].startswith("▶ 1:15")
        click(p, "Stop “Code”")
        assert [call[:2] for call in site.calls] == [("PATCH", "activities/101/stop_timer")] and menu(p)["title"] == "1:15"
        click(p, "Continue “")
        assert site.calls[-1][1].endswith("/start_timer") and menu(p)["title"].startswith("▶ ")
        click(p, "Сайт", "Дизайн")
        assert site.calls[-1][:2] == ("POST", "activities") and site.calls[-1][2]["task_id"] == 11 and site.calls[-1][2]["hours"] == ""
        # The favourites are chosen in the window of the menu's tools.
        click(p, "Manage Favorites…")
        assert called(p, "host.window.launchCommand")[-1]["commandName"] == "menu_bar_tools"
        s, view = p.open("menu_bar_tools", preferences=MOCO)
        assert view["mode"] == "view"
        # Trouble with a click is told, and the timer known so far stays in the menu.
        site.down = 503, "busy"
        click(p, "Сайт", "Code")
        assert called(p, "host.notifications.show")[-1]["title"] == "Service Trouble" and menu(p)["title"].startswith("▶ ")
        site.down = None
        click(p, "Refresh Now")
    # After a restart of the app the key comes from the encrypted file.
    with start("moco", data, site, secrets=["moco-secret"]) as p:
        assert p.request("background.activate", key="moco_menu_bar", data={}) is True
        s, _ = p.open("menu_bar_tools", preferences=MOCO)
        until(p, s, lambda: called(p, "host.tray.set"), "the menu")
        assert menu(p)["title"].startswith("▶ ")
        click(p, "Remove This Item")
        assert called(p, "host.tray.remove") == [{"resourceId": "moco_menu_bar"}] and called(p, "host.background.release")


def test_moco_tools(data):
    site = Moco()
    with start("moco", data, site, secrets=["moco-secret"]) as p:
        s, view = p.open("menu_bar_tools", preferences=MOCO)
        assert titles(view) == ["Today's Activities", "Tasks and Projects", "Manage Favorites", "Menu Bar Settings"]
        assert empty(do(p, s, "Open", "Manage Favorites"))[0] == "No Favorites"
        back(p, s)
        do(p, s, "Open", "Tasks and Projects")
        for name in ("Дизайн", "Code", "Support"):
            do(p, s, "Set to Favorite", name)
        do(p, s, "Start Timer", "Support")
        assert site.calls[-1][2]["task_id"] == 21
        s, _ = p.open("menu_bar_tools", preferences=MOCO)
        view = do(p, s, "Open", "Manage Favorites")
        assert titles(view) == ["Дизайн", "Code", "Support"]
        assert titles(do(p, s, "Move to Top", "Support")) == ["Support", "Дизайн", "Code"]
        assert titles(do(p, s, "Move Down", "Support")) == ["Дизайн", "Support", "Code"]
        assert titles(do(p, s, "Remove from Favorites", "Code")) == ["Дизайн", "Support"]
        back(p, s)
        do(p, s, "Open", "Menu Bar Settings")
        assert list(fields(p, s)) == ["total", "customer-7", "customer-8"]
        submit(p, s, "Save Settings", total=False, **{"customer-7": "submenu", "customer-8": "hidden"})
        p.open("moco_menu_bar", preferences=MOCO)
        assert menu(p)["title"] == "▶" and entry(p, "Acme", "Сайт", "Code")


# --- oss-browser ---------------------------------------------------------------------------------

class Oss:
    """Buckets in memory. Every request must carry a right signature, worked out here again."""

    def __init__(self, secret):
        self.secret, self.objects, self.calls, self.down = secret, {}, [], None
        self.regions = {"box": "oss-cn-hangzhou", "far": "oss-eu-central-1"}
        self.rules = {"box": "private", "far": "public-read"}

    def signature(self, method, bucket, path, query, headers, stamp):
        region = self.regions[bucket or "box"].removeprefix("oss-")
        lines = "".join(f"{name}:{value}\n" for name, value in sorted(headers.items()))
        text = f"{method}\n/{bucket + path if bucket else ''}\n{'&'.join(sorted(filter(None, query)))}\n{lines}\n\nUNSIGNED-PAYLOAD"

        def mac(key, part):
            return hmac.new(key, part.encode(), hashlib.sha256).digest()

        key = f"aliyun_v4{self.secret}".encode()
        for part in (stamp[:8], region, "oss", "aliyun_v4_request"):
            key = mac(key, part)
        digest = hashlib.sha256(text.encode()).hexdigest()
        return mac(key, f"OSS4-HMAC-SHA256\n{stamp}\n{stamp[:8]}/{region}/oss/aliyun_v4_request\n{digest}").hex()

    def opens(self, link):
        """Whether a signed link lets anybody read a private file."""
        host, _, rest = link.removeprefix("https://").partition("/")
        path, _, query = rest.partition("?")
        pairs = query.split("&")
        given = next(pair for pair in pairs if pair.startswith("x-oss-signature="))
        pairs.remove(given)
        stamp = dict(parse_qsl(query))["x-oss-date"]
        return given == "x-oss-signature=" + self.signature("GET", host.split(".")[0], "/" + path, pairs, {}, stamp)

    def __call__(self, method, host, path, query, headers, body):
        def no(status, code):
            return status, f"<?xml version=\"1.0\"?><Error><Code>{code}</Code><Message>because</Message></Error>"

        headers = {name.lower(): value for name, value in headers.items()}
        bucket = host.split(".")[0] if host.count(".") == 3 else ""
        key, asked_for = unquote(path[1:]), dict(parse_qsl(query, keep_blank_values=True))
        self.calls.append((method, f"{bucket}/{key}", asked_for, headers))
        if self.down:
            return no(*self.down)
        signed = {name: value for name, value in headers.items() if name.startswith("x-oss-") or name in ("content-type", "content-md5")}
        right = self.signature(method, bucket, path, query.split("&"), signed, headers["x-oss-date"])
        if not headers["authorization"].endswith(f"Signature={right}"):
            return no(403, "SignatureDoesNotMatch")
        if not bucket:
            rows = "".join(f"<Bucket><Name>{name}</Name><Location>{region}</Location></Bucket>" for name, region in self.regions.items())
            return 200, f"<ListAllMyBucketsResult><Buckets>{rows}</Buckets></ListAllMyBucketsResult>"
        if "acl" in asked_for:
            return 200, f"<AccessControlPolicy><AccessControlList><Grant>{'default' if key else self.rules[bucket]}</Grant></AccessControlList></AccessControlPolicy>"
        if method == "GET" and not key:
            return 200, self.listing(bucket, asked_for)
        found = self.objects.get((bucket, key))
        if method in ("GET", "HEAD"):
            if found is None:
                return no(404, "NoSuchKey")
            part = re.fullmatch(r"bytes=0-(\d+)", headers.get("range", ""))
            return (206, found[:int(part[1]) + 1]) if part else (200, found)
        if method == "DELETE":
            self.objects.pop((bucket, key), None)
            return 204, ""
        if headers.get("x-oss-forbid-overwrite") == "true" and found is not None:
            return no(409, "FileAlreadyExists")
        source = headers.get("x-oss-copy-source")
        if source:
            self.objects[bucket, key] = self.objects[tuple(unquote(source)[1:].split("/", 1))]
            return 200, "<CopyObjectResult><ETag>x</ETag></CopyObjectResult>"
        self.objects[bucket, key] = body
        return 200, ""

    def listing(self, bucket, asked_for):
        prefix, slash = asked_for.get("prefix", ""), asked_for.get("delimiter")
        names = {}
        for owner, key in sorted(self.objects):
            if owner == bucket and key.startswith(prefix):
                rest = key[len(prefix):]
                group = slash and "/" in rest
                names[prefix + rest.split("/")[0] + "/" if group else key] = group
        after = asked_for.get("marker", asked_for.get("continuation-token", ""))
        names = [(name, group) for name, group in sorted(names.items()) if name > after]
        size = int(asked_for.get("max-keys", 100))
        rows = "".join(
            f"<CommonPrefixes><Prefix>{quote(name, safe='')}</Prefix></CommonPrefixes>" if group
            else f"<Contents><Key>{quote(name, safe='')}</Key><Size>{len(self.objects[bucket, name])}</Size><LastModified>2026-06-10T12:00:00.000Z</LastModified></Contents>" for name, group in names[:size])
        cut = len(names) > size
        last = escape(quote(names[size - 1][0], safe="")) if cut else ""
        end = f"<NextMarker>{last}</NextMarker><NextContinuationToken>{last}</NextContinuationToken>" if cut else ""
        return f"<ListBucketResult><EncodingType>url</EncodingType><IsTruncated>{str(cut).lower()}</IsTruncated>{end}{rows}</ListBucketResult>"

    def made(self):
        """The changes so far."""
        return [(method, name) for method, name, *_ in self.calls if method in ("PUT", "POST", "DELETE")]


def oss(data, **more):
    return {"region": "oss-cn-hangzhou", "accessKeyId": "AKID", "accessKeySecret": "oss-secret", "bucket": "box", "downloadLoc": str(data.resolve() / "Загрузки"), **more}


def test_oss_files(data):
    site = Oss("oss-secret")
    site.objects = {("box", name): body for name, body in {
        "Фото/a b+c&d.png": b"png", "Фото/б.txt": "Привет ``` мир".encode(), "docs/": b"", "docs/read me.md": b"# Hello", "empty/": b"", "notes.txt": b"notes", "x/../evil.txt": b"evil"}.items()}
    down = data.resolve() / "Загрузки"
    with start("oss-browser", data, site, secrets=["oss-secret"]) as p:
        s, view = p.open("oss-manager")
        assert "Open Settings" in offers(p, s) and not site.calls
        site.down = 403, "InvalidAccessKeyId"
        s, view = p.open("oss-manager", preferences=oss(data))
        assert not titles(view)
        site.down = None
        view = do(p, s, "Refresh")
        assert titles(view) == ["docs", "empty", "x", "Фото", "notes.txt"]
        assert titles(p.search(s, "no")) == ["notes.txt"]
        p.search(s, "")
        # Into a folder with Cyrillic letters, spaces and signs.
        view = do(p, s, "Open Folder", "Фото")
        assert titles(view) == ["a b+c&d.png", "б.txt"]
        view = do(p, s, "Show Details", "б.txt")
        assert "Привет ``` мир" in page(view)
        do(p, s, "Copy URL to Clipboard")
        assert copied(p).startswith("https://box.oss-cn-hangzhou.aliyuncs.com/%D0%A4%D0%BE%D1%82%D0%BE/%D0%B1.txt?") and site.opens(copied(p))
        back(p, s)
        do(p, s, "Open in Browser", "a b+c&d.png")
        assert "/a%20b%2Bc%26d.png?" in opened(p) and site.opens(opened(p))
        # Download: a new file at once, an existing one only after a question.
        do(p, s, "Download File", "б.txt")
        assert (down / "б.txt").read_text(encoding="utf-8") == "Привет ``` мир" and called(p, "host.shell.reveal")
        (down / "б.txt").write_text("мой", encoding="utf-8")
        p.say["response"] = 0
        do(p, s, "Download File", "б.txt")
        assert (down / "б.txt").read_text(encoding="utf-8") == "мой" and "б.txt" in asked(p)[0]["message"]
        p.say["response"] = 1
        do(p, s, "Download File", "б.txt")
        assert (down / "б.txt").read_text(encoding="utf-8").startswith("Привет") and [file.name for file in down.iterdir()] == ["б.txt"]
        # Rename and copy never replace another object by themselves.
        do(p, s, "Rename File", "б.txt")
        for bad in ("", ".."):
            submit(p, s, "Rename File", error="Check the Form", name=bad)
        assert not site.made()
        p.say["response"] = 0
        submit(p, s, "Rename File", name="a b+c&d.png")
        assert not site.made() and "a b+c&d.png" in asked(p)[-1]["message"]
        p.say["response"] = 1
        view = submit(p, s, "Rename File", name="в 😀.txt")
        assert site.made() == [("PUT", "box/Фото/в 😀.txt"), ("DELETE", "box/Фото/б.txt")] and titles(view) == ["a b+c&d.png", "в 😀.txt"]
        view = do(p, s, "Copy File", "в 😀.txt")
        twin = next(name for name in titles(view) if name not in ("a b+c&d.png", "в 😀.txt"))
        assert site.objects["box", "Фото/в 😀.txt"] == site.objects["box", f"Фото/{twin}"]
        # Delete.
        p.say["response"] = 0
        do(p, s, "Delete File", twin)
        assert len(site.made()) == 3 and twin in asked(p)[-1]["message"] and "box" in asked(p)[-1]["message"]
        p.say["response"] = 1
        view = do(p, s, "Delete File", twin)
        assert site.made()[3:] == [("DELETE", f"box/Фото/{twin}")] and twin not in titles(view)
        back(p, s)
        do(p, s, "Delete Folder", "docs", error="Not Empty")
        do(p, s, "Delete Folder", "empty")
        assert site.made()[4:] == [("DELETE", "box/empty/")]
        # A name with ".." is shown and otherwise left alone.
        do(p, s, "Open Folder", "x")
        do(p, s, "Open Folder", "..")
        for title in ("Download File", "Copy URL to Clipboard", "Delete File"):
            do(p, s, title, "evil.txt", error="Name")
        assert len(site.made()) == 5 and not (down / "evil.txt").exists() and not (down.parent / "evil.txt").exists()


def test_oss_buckets(data):
    site = Oss("oss-secret")
    site.objects = {("box", f"f{number}.txt"): b"" for number in range(5)} | {("box", "Папка/inner/x.txt"): b"", ("far", "public.txt"): b"open"}
    with start("oss-browser", data, site, secrets=["oss-secret"]) as p:
        s, view = p.open("oss-manager", preferences=oss(data, pageSize="2"))
        assert titles(view) == ["f0.txt", "f1.txt"] and view["root"]["props"]["pagination"]["hasMore"]
        more(p, s)
        view = more(p, s)
        assert sorted(titles(view)) == [f"f{number}.txt" for number in range(5)] + ["Папка"] and not view["root"]["props"]["pagination"]["hasMore"]
        # Bookmarks.
        do(p, s, "Add to Bookmarks", "Папка")
        view = do(p, s, "Open Bookmarks", "f0.txt")
        assert titles(view) == ["Папка"]
        assert titles(do(p, s, "Open Folder", "Папка")) == ["inner"]
        s, view = p.open("oss-manager", preferences=oss(data))
        do(p, s, "Open Bookmarks", "f0.txt")
        assert not titles(do(p, s, "Remove from Bookmarks", "Папка"))
        # New folder.
        s, view = p.open("oss-manager", preferences=oss(data))
        do(p, s, "New Folder", "f0.txt")
        submit(p, s, "Create Folder", error="Check the Form", name="a/../b")
        view = submit(p, s, "Create Folder", name="новая")
        assert site.made() == [("PUT", "box/новая/")] and "новая" in titles(view)
        do(p, s, "New Folder", "f0.txt")
        submit(p, s, "Create Folder", error="already", name="новая")
        back(p, s)
        # Another bucket in another region, which is remembered. Its files are public.
        view = choose(p, s, "far")
        assert titles(view) == ["public.txt"]
        do(p, s, "Copy URL to Clipboard", "public.txt")
        assert copied(p) == "https://far.oss-eu-central-1.aliyuncs.com/public.txt"
        s, view = p.open("oss-manager", preferences=oss(data))
        assert titles(view) == ["public.txt"]
        # A bucket that cannot be read leaves the menu to choose another one.
        site.down = 403, "AccessDenied"
        view = do(p, s, "Refresh", "public.txt")
        assert not titles(view)
        site.down = None
        assert "f0.txt" in titles(choose(p, s, "box"))


def test_oss_uploads(data):
    site = Oss("oss-secret")
    site.objects = {("box", "Отчёт.txt"): b"old"}
    file = data.resolve() / "Отчёт.txt"
    file.write_text("new", encoding="utf-8")

    def puts():
        return [call for call in site.calls if call[0] == "PUT"]

    with start("oss-browser", data, site, secrets=["oss-secret"]) as p:
        s, view = p.open("oss-manager", preferences=oss(data))
        do(p, s, "Upload to Current Folder", "Отчёт.txt")
        submit(p, s, "Upload", error="Check the Form")
        p.say["response"] = 0
        submit(p, s, "Upload", file=[str(file)])
        assert not puts() and "Отчёт.txt" in asked(p)[0]["message"] and site.objects["box", "Отчёт.txt"] == b"old"
        p.say["response"] = 1
        site.down = 503, "ServiceUnavailable"
        submit(p, s, "Upload", error="Trouble", file=[str(file)])
        assert len(puts()) <= 1, "an upload is not repeated"
        site.down = None
        count = len(puts())
        submit(p, s, "Upload", file=[str(file)])
        assert len(puts()) == count + 1 and puts()[-1][3]["x-oss-forbid-overwrite"] == "false"
        assert site.objects["box", "Отчёт.txt"] == b"new" and site.opens(copied(p))
        # Named by content, without a link, and refused by the service when it appeared meanwhile.
        s, view = p.open("oss-manager", preferences=oss(data, renameFileAs="md5OfContent", copyUrlAfterUpload=False))
        do(p, s, "Upload to Current Folder", "Отчёт.txt")
        view = submit(p, s, "Upload", file=[str(file)])
        assert hashlib.md5(b"new").hexdigest() + ".txt" in titles(view) and len(called(p, "host.clipboard.write")) == 1
        assert puts()[-1][3]["x-oss-forbid-overwrite"] == "true"


def test_oss_large_files(data):
    site = Oss("oss-secret")
    large = os.urandom(1024 * 1024) * 11
    site.objects = {("box", "Фильм.mp4"): large}
    file, down = data.resolve() / "up.bin", data.resolve() / "Загрузки"
    file.write_bytes(large)
    with start("oss-browser", data, site, secrets=["oss-secret"]) as p:
        s, view = p.open("oss-manager", preferences=oss(data, streamThreshold="10"))
        do(p, s, "Download File", "Фильм.mp4")
        until(p, s, lambda: len(called(p, "host.background.release")) == 1, "the end of the download")
        assert len(called(p, "host.notifications.show")) == 1 and (down / "Фильм.mp4").read_bytes() == large
        do(p, s, "Upload to Current Folder", "Фильм.mp4")
        submit(p, s, "Upload", file=[str(file)])
        until(p, s, lambda: len(called(p, "host.background.release")) == 2, "the end of the upload")
        assert len(called(p, "host.notifications.show")) == 2 and site.objects["box", "up.bin"] == large
        assert called(p, "host.background.retain")[1]["key"] == called(p, "host.background.release")[1]["key"]
        # A failure is told as well, and nothing half-done is left.
        (down / "Фильм.mp4").unlink()
        del site.objects["box", "Фильм.mp4"]
        do(p, s, "Download File", "Фильм.mp4")
        until(p, s, lambda: len(called(p, "host.notifications.show")) == 3, "the notification")
        assert "Not Downloaded" in called(p, "host.notifications.show")[2]["title"] and not list(down.iterdir())


# --- rhttp ---------------------------------------------------------------------------------------

def new_request(p, s, **values):
    """Opens the form for a new request and fills it."""
    do(p, s, "New Request")
    method = values.pop("method", "GET")
    if method != "GET":
        change(p, s, "method", method)
    if "bodyType" in values:
        change(p, s, "bodyType", values.pop("bodyType"))
    return filled(p, s, values)


def ran(p, s, title, row=None, /, **values):
    """Runs a request and waits for the end. A slower one shows a screen to stop it first."""
    do(p, s, title, row, **values)
    until(p, s, lambda: "Cancel Request" not in offers(p, s), "the answer")
    return p.shows[s]


def add_header(p, s, values, name, value):
    do(p, s, "Add Header", **values)
    row = [field for field in fields(p, s) if field.startswith("h-key-")][-1].removeprefix("h-key-")
    return filled(p, s, {f"h-key-{row}": name, f"h-value-{row}": value})


def test_rhttp_requests(data):
    site = Site({
        "GET api.example/items": lambda query, *_: {"items": [{"id": 1.5, "имя": "Ада"}], "query": query},
        "POST api.example/items": (201, {"ok": True}), "POST api.example/form": {"ok": 1}, "POST api.example/graphql": {"data": None},
        "GET api.example/page": (200, "<h1>Привет</h1>", {"Content-Type": "text/html"}), "GET api.example/image": (200, b"\x89PNG\0\0", {"Content-Type": "image/png"}),
    })
    with start("rhttp", data, site, effects={"host.apps.list": [{"name": "Zed", "path": "/Applications/Zed.app"}]}) as p:
        s, view = p.open("index")
        assert empty(view)[0] == "No Requests"
        values = new_request(p, s, url="https://api.example/items", title="Все", params="{\"q\": \"мост & co\"}")
        view = ran(p, s, "Run Request", **values)
        assert "\"id\": 1.5" in page(view) and panel(view)["Status"] == "200 OK" and "Certificate" not in panel(view)
        assert len(site.calls) == 1 and site.calls[0][1] == {"q": "мост & co"}
        do(p, s, "Copy Full Body")
        assert json.loads(copied(p))["items"][0]["имя"] == "Ада"
        do(p, s, "Show Headers")
        do(p, s, "Show Body")
        do(p, s, "Open Response in Editor")
        assert Path(opened(p)).suffix == ".json" and json.loads(Path(opened(p)).read_text(encoding="utf-8"))["items"][0]["имя"] == "Ада"
        # The explorer.
        view = do(p, s, "Explore Full Body")
        assert titles(view) == ["items", "query"]
        do(p, s, "Open Node", "items")
        view = do(p, s, "Open Node", titles(p.shows[s])[0])
        assert titles(view) == ["id", "имя"]
        do(p, s, "Copy Key", "имя")
        assert copied(p) == "имя"
        do(p, s, "Copy Value", "имя")
        assert "Ада" in copied(p)
        back(p, s)
        back(p, s)
        # Saved, sorted, deleted.
        view = do(p, s, "Save Request", **filled(p, s, {}))
        assert titles(view) == ["Все"]
        values = new_request(p, s, method="POST", bodyType="JSON", url="https://api.example/items", body="{\"n\": 1", title="А новый")
        do(p, s, "Save Request", error="Check the Form", **values)
        view = do(p, s, "Save Request", **{**values, "body": "{\"n\": 1.10}"})
        assert sorted(titles(view)) == ["А новый", "Все"]
        assert titles(p.search(s, "POST")) == ["А новый"]
        p.search(s, "")
        view = ran(p, s, "Run Request", "А новый")
        posts = site.sent("POST")
        assert len(posts) == 1 and posts[0][2] == {"n": 1.1} and posts[0][3]["content-type"] == "application/json" and panel(view)["Status"] == "201 Created"
        back(p, s)
        p.say["response"] = 0
        do(p, s, "Delete Request", "А новый")
        assert "А новый" in asked(p)[0]["message"] and len(titles(p.shows[s])) == 2
        p.say["response"] = 1
        assert titles(do(p, s, "Delete Request", "А новый")) == ["Все"]
        # Form fields and GraphQL.
        values = new_request(p, s, method="POST", bodyType="FORM_DATA", url="https://api.example/form", body="[{\"key\":\"name\",\"value\":\"Ада\"}]")
        ran(p, s, "Run Request", **values)
        assert "multipart/form-data; boundary=" in site.calls[-1][3]["content-type"] and "name=\"name\"" in site.calls[-1][2] and "Ада" in site.calls[-1][2]
        s, _ = p.open("index")
        values = new_request(p, s, method="GRAPHQL", url="https://api.example/graphql", query="{ a }", variables="{\"n\": 5}")
        ran(p, s, "Run Request", **values)
        assert site.calls[-1][2] == {"query": "{ a }", "variables": {"n": 5}} and site.calls[-1][0].startswith("POST")
        # A page and a picture.
        s, _ = p.open("index")
        view = ran(p, s, "Run Request", **new_request(p, s, url="https://api.example/page"))
        assert "Привет" in page(view)
        s, _ = p.open("index")
        view = ran(p, s, "Run Request", **new_request(p, s, url="https://api.example/image"))
        assert "not text" in page(view)
        # Another editor, and the certificate check turned off, which every title says.
        s, view = p.open("index", preferences={"preferredEditor": "zed", "disableSSLVerification": True})
        assert view["title"].endswith("certificates not checked")
        view = ran(p, s, "Run Request", "Все")
        assert panel(view)["Certificate"] == "Not checked"
        do(p, s, "Open Response in Editor")
        assert called(p, "host.shell.openWithApp")[-1]["appPath"] == "/Applications/Zed.app"


def test_rhttp_secrets_and_chains(data):
    def login(_, sent, __):
        return (200, {"data": {"token": "chain-token"}}) if sent == {"key": "s3cret-value"} else (403, {"message": "wrong"})

    site = Site({
        "POST api.example/login": login, "GET api.example/me": {"ok": True},
        "GET api.example/away": (302, "", {"Location": "https://other.example/x"}), "GET other.example/x": {"ok": True},
        "POST api.example/away": (307, "", {"Location": "https://other.example/x"}),
    })
    with start("rhttp", data, site) as p:
        s, _ = p.open("index")
        do(p, s, "Manage Environments")
        for key, value, secret in (("base", "https://api.example", False), ("key", "s3cret-value", True)):
            do(p, s, "Add Variable")
            submit(p, s, "Save Variable", key=key, value=value, isSecret=secret)
        view = p.shows[s]
        assert "s3cret" not in json.dumps(view) and side(view, "base") == ["https://api.example"]
        do(p, s, "Add Variable")
        submit(p, s, "Save Variable", error="Check the Form", key="a b", value="1")
        back(p, s)
        back(p, s)
        # A login whose token goes to the next request only.
        values = new_request(p, s, method="POST", bodyType="JSON", title="Login", url="{{base}}/login", body="{\"key\": \"{{key}}\"}")
        do(p, s, "Add Response Action", **values)
        rule = next(name for name in fields(p, s) if name.startswith("r-key-")).removeprefix("r-key-")
        do(p, s, "Save Request", **filled(p, s, {f"r-path-{rule}": "data.token", f"r-key-{rule}": "token", f"r-storage-{rule}": "TEMPORARY"}))
        values = add_header(p, s, new_request(p, s, title="Я", url="{{base}}/me"), "Authorization", "Bearer {{token}}")
        do(p, s, "Add Pre-Request Action", **values)
        first = next(name for name in fields(p, s) if name.startswith("p-request-"))
        login_id = next(child["props"]["value"] for child in fields(p, s)[first]["children"] if "Login" in child["props"]["title"])
        do(p, s, "Save Request", **filled(p, s, {first: login_id}))
        site.calls.clear()
        ran(p, s, "Run Request", "Я")
        assert [call[0] for call in site.calls] == ["POST api.example/login", "GET api.example/me"]
        assert site.calls[1][3]["authorization"] == "Bearer chain-token"
        back(p, s)
        # When the first one fails, the request itself is not sent.
        good, site.table["POST api.example/login"] = login, (403, {"message": "wrong"})
        site.calls.clear()
        ran(p, s, "Run Request", "Я")
        assert [call[0] for call in site.calls] == ["POST api.example/login"]
        site.table["POST api.example/login"] = good
        back(p, s)
        # Another server gets no key and no body.
        values = add_header(p, s, new_request(p, s, url="{{base}}/away"), "Authorization", "Bearer {{key}}")
        values = add_header(p, s, values, "X-Key", "{{key}}")
        site.calls.clear()
        ran(p, s, "Run Request", **values)
        assert [call[0] for call in site.calls] == ["GET api.example/away", "GET other.example/x"]
        assert site.calls[0][3]["x-key"] == "s3cret-value" and not {"authorization", "x-key", "cookie"} & set(site.calls[1][3])
        back(p, s)
        change(p, s, "method", "POST")
        site.calls.clear()
        view = ran(p, s, "Run Request", **filled(p, s, {}))
        assert [call[0] for call in site.calls] == ["POST api.example/away"] and panel(view)["Status"].startswith("307")
        s, _ = p.open("index")
        do(p, s, "View History", "Я")
        s, _ = p.open("index")
        do(p, s, "Backup All Data", "Я")
        # Copied for a shell the secret is there, because the command needs it, and that is said.
        reply = do(p, s, "Copy as cURL", "Login")
        assert "secret" in said(reply) and "s3cret-value" in copied(p)
        assert "s3cret-value" not in json.dumps(p.replies, ensure_ascii=False)
    assert not any(b"s3cret-value" in file.read_bytes() for file in (data / "store").rglob("*") if file.is_file())


def test_rhttp_waiting(data):
    def slow(*_):
        time.sleep(1.6)
        return {"done": True}

    site = Site({"POST api.example/slow": slow})
    with start("rhttp", data, site) as p:
        s, _ = p.open("index")
        do(p, s, "Run Request", **new_request(p, s, method="POST", url="https://api.example/slow"))
        assert "Cancel Request" in offers(p, s)
        until(p, s, lambda: "Cancel Request" not in offers(p, s), "the answer")
        assert "\"done\": true" in page(p.shows[s]) and len(site.calls) == 1, "a change is sent once"
        back(p, s)
        do(p, s, "Run Request", **filled(p, s, {}))
        reply = do(p, s, "Cancel Request")
        assert "Cancelled" in said(reply) and "url" in fields(p, s)
        time.sleep(1)
        assert len(site.calls) == 2
    with start("rhttp", data, site, env={"TEZBAR_PORT_FIXTURE_ORIGIN": "http://127.0.0.1:9"}) as p:
        s, _ = p.open("index")
        ran(p, s, "Run Request", **new_request(p, s, url="https://api.example/x"))
        do(p, s, "Copy Error Message")
        assert copied(p)
    # The same request works again when the server is back.
    with start("rhttp", data, Site({"GET api.example/x": {"back": True}})) as p:
        s, _ = p.open("index")
        view = ran(p, s, "Run Request", **new_request(p, s, url="https://api.example/x"))
        assert "\"back\": true" in page(view)


def test_rhttp_imports_and_history(data):
    site = Site({"POST api.example/v1": {"ok": True}})
    with start("rhttp", data, site) as p:
        s, view = p.open("index")
        p.clip = "rm -rf / ; echo"
        do(p, s, "New Request from cURL", error="cURL")
        p.clip = "curl -X POST 'https://api.example/v1' -H 'X-Name: Ada' --data '{\"a\":\"$(touch x)\"}'"
        do(p, s, "New Request from cURL")
        now = filled(p, s, {})
        assert (now["method"], now["url"], now["body"]) == ("POST", "https://api.example/v1", "{\"a\":\"$(touch x)\"}")
        do(p, s, "Save Request", **{**now, "title": "Из cURL"})
        do(p, s, "Copy as cURL", "Из cURL")
        p.clip = copied(p)
        do(p, s, "New Request from cURL")
        again = filled(p, s, {})
        assert all(again[name] == now[name] for name in ("method", "url", "body")) and "Ada" in again.values()
        s, _ = p.open("index")
        # A collection goes out through the clipboard and comes back as a new one.
        do(p, s, "Export Collection", "Из cURL")
        text = copied(p)
        for bad in ("", "{", text.replace("[", "[" * 100_000, 1), "x" * (5 * 1024 * 1024 + 1)):
            p.clip = bad
            do(p, s, "Import Collection from Clipboard", "Из cURL", error=" ")
        p.clip = json.dumps({**json.loads(text), "title": "Чужая"})
        view = do(p, s, "Import Collection from Clipboard", "Из cURL")
        assert "Чужая" in titles(view, "List.Dropdown.Item") and titles(view) == ["Из cURL"]
        # History.
        ran(p, s, "Run Request", "Из cURL")
        assert len(site.calls) == 1 and site.calls[0][3]["x-name"] == "Ada"
        back(p, s)
        view = do(p, s, "View History", "Из cURL")
        assert titles(view) == ["Из cURL"]
        ran(p, s, "Re-Run Request", "Из cURL")
        assert len(site.calls) == 2
        back(p, s)
        p.say["response"] = 0
        count = len(titles(p.shows[s]))
        do(p, s, "Clear All History", "Из cURL")
        assert len(titles(p.shows[s])) == count == 2
        p.say["response"] = 1
        assert len(titles(do(p, s, "Delete Entry", "Из cURL"))) == 1
        assert not titles(do(p, s, "Clear All History", "Из cURL"))
        back(p, s)
        # Environments.
        p.clip = json.dumps([{"id": "x", "name": "Dev", "variables": {"a": {"value": "1"}, "b": {"value": "imported-secret", "isSecret": True}}}])
        questions = len(asked(p))
        do(p, s, "Import Environments from Clipboard", "Из cURL")
        assert len(asked(p)) == questions + 1
        view = do(p, s, "Manage Environments", "Из cURL")
        assert titles(view) == ["a", "b"]
        do(p, s, "Create New Environment", "a")
        view = submit(p, s, "Save Environment", name="Прод")
        assert not titles(view)
        assert "imported-secret" not in json.dumps(p.replies)
        # Deleting a collection asks and names it.
        s, _ = p.open("index")
        p.say["response"] = 0
        do(p, s, "Delete Collection", "Из cURL")
        assert "Чужая" in json.dumps(asked(p)[-1], ensure_ascii=False) and titles(p.shows[s]) == ["Из cURL"]
        p.say["response"] = 1
        do(p, s, "Delete Collection", "Из cURL")
        assert "Чужая" not in titles(p.shows[s], "List.Dropdown.Item")
    assert not any(b"imported-secret" in file.read_bytes() for file in (data / "store").rglob("*") if file.is_file())


if __name__ == "__main__":
    run(globals())
