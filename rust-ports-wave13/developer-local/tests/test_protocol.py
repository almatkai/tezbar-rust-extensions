"""Protocol tests for the developer-local lane. Run through tools/verify.py.

Docker is always a fake engine on a private named pipe (a Unix socket on macOS) or a local port,
SSH keys live in a temporary home folder, and `ping` is a stand-in script except for one ping of
127.0.0.1 on Windows.
"""
import calendar
from contextlib import contextmanager
import datetime
import hashlib
import io
import json
import os
from pathlib import Path
import socket
import sys
import tempfile
from threading import Thread
from urllib.parse import unquote
from uuid import uuid4
import zipfile

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import FakeTools, MAC, Port, action, items, mac_only, nodes, run, titles, web, windows_only  # noqa: E402

if not MAC:
    import _winapi

BINS = sys.argv[1]
COPY, PASTE, CONFIRM = "host.clipboard.write", "host.clipboard.pasteText", "host.dialog.confirm"


def markdown(view):
    return view["root"]["props"]["markdown"]


def item(view, title):
    return next(row for row in items(view) if row["title"] == title)


def act(port, session, view, title, row=None, /, **values):
    """Runs an action by its title, optionally the one of the row called `row`."""
    return port.act(session, action(view, title, item(view, row) if row else None), **values)


def notice(reply):
    return reply["effects"][0]["title"]


def fields(view):
    return {n["props"]["id"]: n["props"] for n in nodes(view["root"]) if n["props"].get("id")}


# --- Docker ---------------------------------------------------------------------------------

class Engine:
    """A Docker engine with three containers and two images, listening on a named pipe or a Unix socket."""

    def __init__(self):
        name = f"tezbar-w13-{uuid4()}"
        # A socket path may be at most 103 bytes long, so it is not in the data folder.
        self.pipe = os.path.join(tempfile.gettempdir(), name[:24]) if MAC else "\\\\.\\pipe\\" + name
        self.address = self.pipe.replace("\\", "/")
        self.url = ("unix://" if MAC else "npipe://") + self.address
        self.calls, self.errors, self.alive = [], {}, False
        self.containers = {
            "aaa111": ["web", "nginx:1", "running", "shop"],
            "bbb222": ["db", "postgres:16", "exited", "shop"],
            "ccc333": ["привет-😀", "redis:7", "exited", None],
        }
        self.images = {"sha256:" + "1" * 64: ["nginx:1"], "sha256:" + "2" * 64: ["<none>:<none>"]}

    def __enter__(self):
        self.alive = True
        if MAC:
            self.socket = socket.socket(socket.AF_UNIX)
            self.socket.bind(self.pipe)
            self.socket.listen()
            Thread(target=self._accept, args=(self.socket,), daemon=True).start()
        else:
            self._listen()
        return self

    def __exit__(self, *_):
        self.alive = False
        if MAC:
            with socket.socket(socket.AF_UNIX) as last:
                last.connect(self.pipe)  # Wake the thread that waits for a client.
            os.unlink(self.pipe)
            return
        try:  # Wake the waiting instance so that the pipe name disappears.
            _winapi.CloseHandle(_winapi.CreateFile(self.pipe, 0xC0000000, 0, 0, 3, 0, 0))
        except OSError:
            pass

    def _accept(self, listener):
        with listener:
            while True:
                client, _ = listener.accept()
                if not self.alive:
                    client.close()
                    return
                Thread(target=self._client, args=(client,), daemon=True).start()

    def _client(self, client):
        def read():
            data = client.recv(65536)
            if not data:
                raise OSError("The client hung up")
            return data
        with client:
            try:
                self._talk(read, client.sendall)
            except OSError:
                pass

    def _listen(self):
        handle = _winapi.CreateNamedPipe(self.pipe, _winapi.PIPE_ACCESS_DUPLEX, 0, 255, 65536, 65536, 0, 0)
        Thread(target=self._serve, args=(handle,), daemon=True).start()

    def _serve(self, handle):
        try:
            try:
                _winapi.ConnectNamedPipe(handle, False)
            except OSError as error:
                if error.winerror != 535:  # Already connected.
                    raise
            if not self.alive:
                return
            self._listen()
            self._talk(lambda: _winapi.ReadFile(handle, 65536)[0], lambda reply: _winapi.WriteFile(handle, reply))
        except OSError:
            pass  # The client hung up.
        finally:
            _winapi.CloseHandle(handle)

    def _talk(self, read, write):
        data = b""
        while True:
            while b"\r\n\r\n" not in data:
                data += read()
            head, _, data = data.partition(b"\r\n\r\n")
            lines = head.decode().split("\r\n")
            headers = {k.lower(): v.strip() for k, v in (line.split(":", 1) for line in lines[1:])}
            length = int(headers.get("content-length", 0))
            while len(data) < length:
                data += read()
            body, data = data[:length], data[length:]
            method, target, _ = lines[0].split(" ")
            path, _, query = target.partition("?")
            status, value = self.answer(method, unquote(path), query, json.loads(body) if body else None)
            text = b"" if value is None else json.dumps(value).encode()
            size = b"" if status in (204, 304) else b"Content-Length: %d\r\n" % len(text)
            write(b"HTTP/1.1 %d X\r\n%s\r\n%s" % (status, size, text))

    def answer(self, method, path, query, body):
        if method != "GET":
            self.calls.append((method, path, query, body))
            if path in self.errors:
                return self.errors[path]
        if path == "/containers/json":
            assert query == "all=1", query
            return 200, [{"Id": key, "Names": ["/" + name], "Image": image, "State": state,
                          "Labels": {"com.docker.compose.project": project} if project else {}}
                         for key, (name, image, state, project) in self.containers.items()]
        if path == "/images/json":
            return 200, [{"Id": key, "RepoTags": tags, "Size": 1572864} for key, tags in self.images.items()]
        kind, key, *rest = path.strip("/").split("/")
        if kind == "images" and key in self.images:
            if method == "DELETE":
                del self.images[key]
                return 200, []
            return 200, {"Id": key, "RepoTags": self.images[key], "Size": 1572864, "Os": "linux", "Architecture": "arm64",
                         "Created": "2026-01-02T03:04:05Z",
                         "Config": {"ExposedPorts": {"443/tcp": {}, "80/tcp": {}}, "Env": ["A=1"], "Cmd": ["nginx", "-g"]}}
        if path == "/containers/create":
            self.containers["ddd444"] = ["new", body["Image"], "created", None]
            return 201, {"Id": "ddd444"}
        if key not in self.containers:
            return 404, {"message": f"No such container: {key}"}
        container = self.containers[key]
        if method == "DELETE":
            if container[2] == "running":
                return 409, {"message": "cannot remove a running container"}
            del self.containers[key]
            return 204, None
        if rest == ["json"]:
            return 200, {"Id": key, "Name": "/" + container[0], "Created": "2026-01-02T03:04:05Z",
                         "State": {"Status": container[2], "Running": container[2] == "running"},
                         "Config": {"Image": container[1], "Cmd": ["run", "me"], "Env": ["MODE=prod", "DB_PASSWORD=hunter2"],
                                    "ExposedPorts": {"80/tcp": {}}},
                         "NetworkSettings": {"Ports": {"80/tcp": [{"HostPort": "8080"}]}}}
        wanted = {"start": "running", "restart": "running", "stop": "exited"}[rest[0]]
        if container[2] == wanted and rest[0] != "restart":
            return 304, None
        container[2] = wanted
        return 204, None


def docker(data, engine, effects=None, **env):
    """A Docker extension that sees none of this computer's Docker settings."""
    clean = {"DOCKER_HOST": "", "DOCKER_CONTEXT": "", "DOCKER_TLS_VERIFY": "", "DOCKER_CERT_PATH": "",
             "DOCKER_CONFIG": str(data / "docker-config"), "USERPROFILE": str(data), "HOME": str(data)}
    port = Port(BINS, LANE, "docker", data, effects, env={**clean, **env})
    port.settings = {"socketPath": engine.address} if engine else {}
    return port


def yes(_):
    return {"response": 1}


def test_docker_containers_are_listed_searched_and_grouped(data):
    with Engine() as engine, docker(data, engine) as port:
        session, view = port.open("container_list", preferences=port.settings)
        assert titles(view) == ["web", "db", "привет-😀"], view
        assert item(view, "web")["accessories"] == [{"text": "nginx:1"}] and item(view, "web")["subtitle"] == "running"
        names = [next(a["title"] for a in view["actions"] if a["id"] == key) for key in item(view, "db")["actionIds"]]
        assert names == ["Start Container", "Inspect", "Remove Container", "Copy Container ID"], names
        assert titles(port.search(session, "ПРИВЕТ")) == ["привет-😀"]
        assert titles(port.search(session, "shop postgres")) == ["db"]
        assert titles(port.search(session, "zzz"), "List.EmptyView") == ["No containers"]
        _, view = port.open("container_list", preferences={**port.settings, "groupContainersByState": True})
        assert titles(view, "List.Section") == ["running", "exited"] and titles(view)[0] == "web", view
        assert engine.calls == []


def test_docker_polling_only_redraws_when_something_changed(data):
    with Engine() as engine, docker(data, engine) as port:
        session, view = port.open("container_list", preferences=port.settings)
        assert view["refreshMs"] == 2000
        assert port.refresh(session)["mode"] == "unchanged"
        # The actions of the screen still work after such a poll.
        reply = act(port, session, view, "Start Container", "db")
        assert notice(reply) == "Started db" and engine.containers["bbb222"][2] == "running", reply
        engine.containers["bbb222"][2] = "exited"
        reply = port.refresh(session)
        assert item(reply, "db")["subtitle"] == "exited"


def test_docker_stopping_asks_first_and_runs_once(data):
    answers = [{"response": 0}, {"response": 1}, {"response": 1}, {"response": 1}]
    with Engine() as engine, docker(data, engine, {CONFIRM: lambda _: answers.pop(0)}) as port:
        session, view = port.open("container_list", preferences=port.settings)
        assert act(port, session, view, "Stop Container", "web")["mode"] == "unchanged"
        assert engine.calls == [], engine.calls
        assert port.calls[0][1]["message"] == "Stop web?" and port.calls[0][1]["buttons"] == ["Cancel", "Stop"]
        reply = act(port, session, view, "Restart Container", "web")
        assert notice(reply) == "Restarted web"
        reply = act(port, session, reply, "Stop Container", "web")
        assert notice(reply) == "Stopped web" and item(reply, "web")["subtitle"] == "exited"
        reply = act(port, session, reply, "Remove Container", "web")
        assert notice(reply) == "Removed web" and "web" not in titles(reply)
        assert engine.calls == [("POST", "/containers/aaa111/restart", "", None), ("POST", "/containers/aaa111/stop", "", None),
                                ("DELETE", "/containers/aaa111", "", None)], engine.calls


def test_docker_container_details_and_removal(data):
    with Engine() as engine, docker(data, engine, {CONFIRM: yes, COPY: True}) as port:
        session, view = port.open("container_list", preferences=port.settings)
        detail = act(port, session, view, "Inspect", "web")
        text = markdown(detail)
        assert "# web" in text and "MODE=prod" in text and "hunter2" not in json.dumps(detail), text
        labels = {n["props"]["title"]: n for n in nodes(detail["root"]) if n["props"].get("title")}
        assert labels["Image"]["props"]["text"] == "nginx:1"
        assert labels["Ports"]["children"][0]["props"]["text"] == "80/tcp to 8080"
        act(port, session, detail, "Copy Environment")
        assert port.calls[-1] == (COPY, {"text": "MODE=prod\nDB_PASSWORD=hunter2"}), port.calls
        act(port, session, detail, "Copy Container ID")
        assert port.calls[-1] == (COPY, {"text": "aaa111"})
        assert titles(port.act(session, detail["root"]["props"]["backActionId"]))[0] == "web"
        view = act(port, session, port.search(session, ""), "Inspect", "web")
        view = act(port, session, view, "Stop and Remove Container")
        assert notice(view) == "Stopped and removed web" and titles(view) == ["db", "привет-😀"], view
        assert [call[:2] for call in engine.calls] == [("POST", "/containers/aaa111/stop"), ("DELETE", "/containers/aaa111")]


def test_docker_engine_messages_reach_the_user(data):
    with Engine() as engine, docker(data, engine, {CONFIRM: yes}) as port:
        session, view = port.open("container_list", preferences=port.settings)
        engine.errors["/containers/bbb222/start"] = (500, {"message": "port is already allocated"})
        reply = act(port, session, view, "Start Container", "db")
        assert notice(reply) == "db: port is already allocated" and reply["effects"][0]["style"] == "failure"
        engine.errors.clear()
        engine.containers["bbb222"][2] = "running"  # Started elsewhere in the meantime.
        assert notice(act(port, session, reply, "Start Container", "db")) == "db was already running"
        view = port.search(session, "")
        del engine.containers["aaa111"]
        reply = act(port, session, view, "Inspect", "web")
        assert "No such container" in markdown(reply), reply
        assert "web" not in titles(port.act(session, reply["root"]["props"]["backActionId"]))


def test_docker_projects_start_stop_and_open(data):
    with Engine() as engine, docker(data, engine, {CONFIRM: yes}) as port:
        session, view = port.open("projects_list", preferences=port.settings)
        assert titles(view) == ["shop"] and item(view, "shop")["subtitle"] == "1 running, 1 stopped", view
        view = act(port, session, view, "Start All Containers", "shop")
        assert notice(view) == "Started 1 container(s) of shop" and port.calls == []
        assert item(view, "shop")["subtitle"] == "2 running, 0 stopped"
        view = act(port, session, view, "Stop All Containers", "shop")
        assert notice(view) == "Stopped 2 container(s) of shop" and len(port.calls) == 1
        assert sorted(call[1] for call in engine.calls) == [
            "/containers/aaa111/stop", "/containers/bbb222/start", "/containers/bbb222/stop"], engine.calls
        engine.errors["/containers/aaa111/start"] = (500, {"message": "no space left"})
        view = act(port, session, view, "Start All Containers", "shop")
        assert notice(view) == "1 of 2 containers failed. web: no space left", view
        inside = act(port, session, view, "Show Containers", "shop")
        assert titles(inside) == ["web", "db"], inside
        assert titles(port.act(session, inside["root"]["props"]["backActionId"])) == ["shop"]


def test_docker_images_inspect_create_and_remove(data):
    folder = "/data" if MAC else "C:\\data"
    with Engine() as engine, docker(data, engine, {CONFIRM: yes, COPY: True}) as port:
        first = "sha256:" + "1" * 64
        session, view = port.open("image_list", preferences=port.settings)
        assert titles(view) == ["nginx:1", "2" * 12] and item(view, "nginx:1")["accessories"] == [{"text": "1.5 MB"}], view
        detail = act(port, session, view, "Inspect", "nginx:1")
        assert "nginx" in markdown(detail) and "A=1" in markdown(detail)
        assert any(n["props"].get("text") == "linux / arm64" for n in nodes(detail["root"]))
        form = act(port, session, detail, "Create Container")
        assert fields(form)["port"]["placeholder"] == "80,443", form
        assert port.refresh(session)["mode"] == "unchanged"
        reply = act(port, session, form, "Create and Start Container", port="99999")
        assert reply["mode"] == "no-view" and "not a port" in reply["message"] and engine.calls == [], reply
        engine.errors["/containers/create"] = (409, {"message": "name is in use"})
        assert act(port, session, form, "Create and Start Container", name="web")["message"] == "Not created. name is in use"
        engine.errors.clear()
        engine.calls.clear()
        reply = act(port, session, form, "Create and Start Container", name="my app", port="8080",
                    volume=f"{folder}:/data", env="A=1, B=2")
        assert notice(reply) == "Created and started my app", reply
        assert engine.calls == [
            ("POST", "/containers/create", "name=my%20app",
             {"Image": "nginx:1", "Env": ["A=1", "B=2"],
              "HostConfig": {"Binds": [f"{folder}:/data"], "PortBindings": {"80/tcp": [{"HostPort": "8080"}]}}}),
            ("POST", "/containers/ddd444/start", "", None)], engine.calls
        view = port.act(session, reply["root"]["props"]["backActionId"])
        engine.errors["/images/" + first] = (409, {"message": "image is being used"})
        assert "being used" in notice(act(port, session, view, "Remove Image", "nginx:1"))
        engine.errors.clear()
        reply = act(port, session, port.search(session, ""), "Remove Image", "nginx:1")
        assert notice(reply) == "Removed nginx:1" and titles(reply) == ["2" * 12]
        assert port.calls[0][1]["message"] == "Remove the image nginx:1?"


def test_docker_offline_offers_help_and_recovers(data):
    engine = Engine()
    effects = {"host.settings.open": True, "host.shell.open": True,
               "host.apps.list": [{"name": "Dockerfile Notes", "path": "C:/no.lnk"}, {"name": "Docker Desktop", "path": "C:/Docker Desktop.lnk"}]}
    with docker(data, engine, effects) as port:
        for command in ["container_list", "projects_list", "image_list"]:
            session, view = port.open(command, preferences=port.settings)
            assert "Docker is not running" in markdown(view) and view["refreshMs"] == 2000, view
        act(port, session, view, "Open Settings")
        act(port, session, view, "Launch Docker")
        assert port.calls[-1] == ("host.shell.open", {"target": "C:/Docker Desktop.lnk"}), port.calls
        with engine:
            assert titles(act(port, session, view, "Refresh"))[0] == "nginx:1"
        port.effects["host.apps.list"] = []
        view = port.refresh(session)
        assert "Docker is not running" in markdown(view), view
        assert "not installed" in act(port, session, view, "Launch Docker")["message"]
        with engine:  # Polling alone brings the list back.
            assert titles(port.refresh(session))[0] == "nginx:1"


def test_docker_over_tcp_and_after_bad_answers(data):
    answers = [(500, {"message": "boom"}), (200, "<html>not docker</html>"), (200, [])]
    with web(lambda *_: answers.pop(0)) as (origin, seen):
        with docker(data, None, DOCKER_HOST="tcp://127.0.0.1:1") as port:
            session, view = port.open("container_list", preferences={"socketPath": origin.replace("http", "tcp")})
            assert "boom" in markdown(view), view
            view = act(port, session, view, "Refresh")
            assert "did not answer like a Docker engine" in markdown(view).replace("\\", ""), view
            assert titles(act(port, session, view, "Refresh"), "List.EmptyView") == ["No containers"]
            assert seen[0][:4] == ("GET", "containers", "/json", "all=1"), seen
            for bad, reason in [("run/docker.sock", "must start with /") if MAC else ("/var/run/docker.sock", "named pipe"), ("ssh://me@host", "not supported")]:
                _, view = port.open("container_list", preferences={"socketPath": bad})
                assert reason in markdown(view), view


def test_docker_uses_the_environment_and_the_current_context(data):
    with Engine() as engine:
        with docker(data, None, DOCKER_HOST=engine.url) as port:
            assert titles(port.open("image_list")[1])[0] == "nginx:1"
        config = data / "docker-config"
        meta = config / "contexts/meta" / hashlib.sha256(b"lab").hexdigest()
        meta.mkdir(parents=True)
        (config / "config.json").write_text('{"currentContext": "lab"}')
        (meta / "meta.json").write_text(json.dumps({"Endpoints": {"docker": {"Host": engine.url}}}))
        with docker(data, None) as port:
            assert titles(port.open("container_list")[1])[0] == "web"


def test_docker_long_lists_are_paged(data):
    with Engine() as engine, docker(data, engine) as port:
        engine.containers = {f"id{n}": [f"job-{n}", "x" * 3000, "exited", None] for n in range(230)}
        session, view = port.open("container_list", preferences=port.settings)
        assert len(items(view)) == 100 and view["root"]["props"]["pagination"]["hasMore"]
        more = port.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        assert len(items(more)) == 200
        assert titles(port.search(session, "job-229")) == ["job-229"]


# --- Get SSH Key ----------------------------------------------------------------------------

def ssh(data, effects, **files):
    home = data / "home"
    (home / ".ssh").mkdir(parents=True)
    # A private key that must never be opened, listed or copied.
    (home / ".ssh/id_ed25519").write_text("-----BEGIN OPENSSH PRIVATE KEY-----\nsynthetic\n")
    for name, text in files.items():
        (home / ".ssh" / (name + ".pub")).write_text(text, encoding="utf-8")
    return Port(BINS, LANE, "get-ssh-key", data, effects, env={"USERPROFILE": str(home), "HOME": str(home)})


def test_ssh_index_copies_the_only_key(data):
    with ssh(data, {COPY: True}, id_ed25519="ssh-ed25519 AAAA you@test\n") as port:
        _, reply = port.open("index")
        assert reply["mode"] == "no-view" and reply["message"] == "Copied id_ed25519.pub", reply
        assert port.calls == [(COPY, {"text": "ssh-ed25519 AAAA you@test"})], port.calls


def test_ssh_index_without_keys_or_with_several(data):
    with ssh(data, {"host.window.launchCommand": {"status": "accepted"}}) as port:
        assert "No public SSH keys" in port.open("index")[1]["message"] and port.calls == []
        folder = data / "home/.ssh"
        (folder / "a.pub").write_text("-----BEGIN RSA PRIVATE KEY-----")
        assert "private key" in port.open("index")[1]["message"] and port.calls == []
        (folder / "b.pub").write_text("ssh-rsa BBBB")
        port.open("index")
        assert port.calls == [("host.window.launchCommand", {"commandName": "list"})], port.calls
        for file in folder.iterdir():
            file.unlink()
        folder.rmdir()
        assert "No public SSH keys" in port.open("index")[1]["message"]


def test_ssh_list_copies_and_reveals(data):
    keys = {"work": "ssh-rsa AAAA work", "ключ": "ssh-ed25519 BBBB дом 😀"}
    with ssh(data, {COPY: True, "host.shell.reveal": True}, **keys) as port:
        session, view = port.open("list")
        assert titles(view) == ["work.pub", "ключ.pub"] and "synthetic" not in json.dumps(view), view
        assert item(view, "work.pub")["accessories"] == [{"text": "ssh-rsa"}]
        assert act(port, session, view, "Copy SSH Key", "ключ.pub")["message"] == "Copied ключ.pub"
        act(port, session, view, "Show in Finder" if MAC else "Show in Explorer", "work.pub")
        assert port.calls == [(COPY, {"text": keys["ключ"]}),
                              ("host.shell.reveal", {"path": str(data / "home/.ssh/work.pub")})], port.calls
        for file in (data / "home/.ssh").glob("*.pub"):
            file.unlink()
        assert "no longer" in act(port, session, view, "Copy SSH Key", "work.pub")["message"]
        assert titles(act(port, session, view, "Refresh"), "List.EmptyView") == ["No public keys"]


# --- Cron Description -----------------------------------------------------------------------

def texts(view):
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(view["root"]) if n["type"] == "Form.Description"}


def change(port, session, view, field, value):
    return port.act(session, fields(view)[field]["actionId"], value=value)


def test_cron_describes_while_typing_and_copies(data):
    with Port(BINS, LANE, "cron-description", data, {COPY: True}) as port:
        session, view = port.open("index", preferences={"defaultTimezone": "America/New_York"})
        assert fields(view)["timezone"]["defaultValue"] == "America/New_York"
        assert texts(view)["Description"] == "Every minute" and "effects" not in view, view
        view = change(port, session, view, "cron", "30 9 * * mon-fri")
        assert texts(view)["Description"] == "At 09:30, on Monday to Friday"
        assert "09:30:00" in texts(view)["Next Run"] and "(America/New_York)" in texts(view)["Next Run"], view
        assert len(texts(view)["After That"].splitlines()) == 3
        view = change(port, session, view, "timezone", "Asia/Tokyo")
        assert "09:30:00 JST (Asia/Tokyo)" in texts(view)["Next Run"], view
        # A copy uses the fields as they are now, even if the last change was not seen yet.
        act(port, session, view, "Copy Description", cron="0 0 1 * *", timezone="Asia/Tokyo")
        act(port, session, view, "Copy Cron Expression", cron="0 0 1 * *", timezone="Asia/Tokyo")
        act(port, session, view, "Copy Next Run", cron="0 0 1 * *", timezone="Asia/Tokyo")
        copied = [call[1]["text"] for call in port.calls]
        assert copied[:2] == ["At 00:00, on day 1 of the month", "0 0 1 * *"] and ":00:00" in copied[2], copied


def test_cron_finds_leap_days_and_impossible_dates(data):
    with Port(BINS, LANE, "cron-description", data, {}) as port:
        session, view = port.open("index", preferences={"defaultTimezone": "UTC"})
        today = datetime.datetime.now(datetime.timezone.utc).date()
        year = next(y for y in range(today.year, today.year + 9)
                    if calendar.isleap(y) and datetime.date(y, 2, 29) > today)
        view = change(port, session, view, "cron", "0 0 29 2 *")
        assert f"Feb 29, {year}, 00:00:00 UTC" in texts(view)["Next Run"], view
        view = change(port, session, view, "cron", "0 0 30 2 *")
        assert texts(view)["Next Run"].startswith("Never"), view
        assert "never runs" in act(port, session, view, "Copy Next Run")["message"] and port.calls == []


def test_cron_explains_mistakes_and_recovers(data):
    with Port(BINS, LANE, "cron-description", data, {COPY: True}) as port:
        session, view = port.open("index", preferences={"defaultTimezone": "Mars/Base"})
        assert "unknown" in notice(view), view
        for text in ["61 * * * *", "", "привет 😀", "* " * 3000]:
            view = change(port, session, view, "cron", text)
            assert fields(view)["cron"]["error"] and texts(view)["Description"] == "—", view
            assert "Nothing copied" in act(port, session, view, "Copy Description")["message"]
        assert port.calls == []
        view = change(port, session, view, "cron", "@daily")
        assert "error" not in fields(view)["cron"] and texts(view)["Description"] == "At 00:00, every day"


# --- Gitignore ------------------------------------------------------------------------------

def archive(extra=0):
    stream = io.BytesIO()
    with zipfile.ZipFile(stream, "w", zipfile.ZIP_DEFLATED) as file:
        for name, body in {"README.md": "no", "Rust.gitignore": "target/\n", "Python.gitignore": "```\n__pycache__/\n",
                           "Global/macOS.gitignore": ".DS_Store\n", **{f"Many{n:03}.gitignore": "x" for n in range(extra)}}.items():
            file.writestr("gitignore-main/" + name, body)
        link = zipfile.ZipInfo("gitignore-main/Cargo.gitignore")
        link.create_system, link.external_attr = 3, 0o120777 << 16
        file.writestr(link, "Rust.gitignore")
    return stream.getvalue()


RUST = "# === Rust ===\ntarget/\n"
MACOS = "# === macOS ===\n.DS_Store\n"


def test_gitignore_selects_combines_and_outputs(data):
    with web(lambda *_: (200, archive())) as (origin, seen):
        with Port(BINS, LANE, "gitignore", data, {COPY: True, PASTE: True}, origin) as port:
            session, view = port.open("gitignore")
            assert seen[0][1:3] == ("codeload.github.com", "/github/gitignore/zip/refs/heads/main"), seen
            assert titles(view) == ["Refresh", "Cargo", "macOS", "Python", "Rust"], titles(view)
            assert view["root"]["props"]["isShowingDetail"] and ".DS_Store" in json.dumps(view)
            act(port, session, view, "Copy to Clipboard", "Cargo")
            assert port.calls.pop() == (COPY, {"text": "# === Cargo ===\ntarget/\n"})
            view = act(port, session, view, "Select", "Rust")
            view = act(port, session, view, "Select", "macOS")
            assert titles(view, "List.Section") == ["", "Selected", "Available"], view
            assert titles(view)[:3] == ["Create .gitignore", "macOS", "Rust"]
            assert act(port, session, view, "Copy to Clipboard", "Create .gitignore")["message"] == "Copied to the clipboard"
            act(port, session, view, "Paste to App", "Create .gitignore")
            assert port.calls == [(COPY, {"text": MACOS + "\n" + RUST}), (PASTE, {"text": MACOS + "\n" + RUST})], port.calls
            detail = act(port, session, view, "Preview", "Create .gitignore")
            assert "macOS, Rust" in markdown(detail) and "target/" in markdown(detail)
            view = port.act(session, detail["root"]["props"]["backActionId"])
            view = act(port, session, act(port, session, view, "Deselect", "Rust"), "Deselect", "macOS")
            assert titles(view)[0] == "Refresh"
            assert titles(port.search(session, "global")) == ["macOS"]
            assert titles(port.search(session, "приве😀т"), "List.EmptyView") == ["No matching templates"]
        assert len(seen) == 1


def test_gitignore_favourites_stay_and_are_selected(data):
    with web(lambda *_: (200, archive())) as (origin, seen):
        with Port(BINS, LANE, "gitignore", data, {}, origin) as port:
            session, view = port.open("gitignore")
            view = act(port, session, view, "Add to Favourites", "Rust")
            assert titles(view)[:2] == ["Create .gitignore", "Rust"] and "Favourites" in titles(view, "List.Section")
        with Port(BINS, LANE, "gitignore", data, {}, origin) as port:
            _, view = port.open("gitignore")
            assert titles(view)[:2] == ["Create .gitignore", "Rust"], view
            session, view = port.open("gitignore", preferences={"autoselect": False, "listdetail": False})
            assert titles(view)[:2] == ["Refresh", "Rust"] and not items(view, "List.Item.Detail"), view
            assert item(view, "Refresh")["subtitle"].startswith("Last updated")
            view = act(port, session, view, "Remove from Favourites", "Rust")
            assert "Favourites" not in titles(view, "List.Section")
        assert len(seen) == 1


def test_gitignore_failures_recover_and_keep_the_old_copy(data):
    answers = [(503, "down"), (200, "not a zip"), (200, archive()), (429, "slow"), (200, archive(150))]
    with web(lambda *_: answers.pop(0)) as (origin, _):
        with Port(BINS, LANE, "gitignore", data, {}, origin) as port:
            session, view = port.open("gitignore")
            assert "having problems" in items(view, "List.EmptyView")[0]["description"], view
            view = act(port, session, view, "Refresh")
            assert "could not be read" in items(view, "List.EmptyView")[0]["description"], view
            view = act(port, session, view, "Refresh")
            assert notice(view) == "Downloaded the latest templates" and "Rust" in titles(view)
            view = act(port, session, view, "Refresh", "Refresh")
            assert "Could not refresh" in notice(view) and "Rust" in titles(view), view
            view = act(port, session, view, "Refresh", "Refresh")
            assert len(items(view)) == 101 and view["root"]["props"]["pagination"]["hasMore"]
            view = port.request("session.call", sessionId=session, operation="extension:load-more", payload={})
            assert "Rust" in titles(view) and not view["root"]["props"]["pagination"]["hasMore"]


# --- Ping -----------------------------------------------------------------------------------

GOOD = """
Обмен пакетами с example.com [93.184.216.34] с 32 байтами данных:
Ответ от 93.184.216.34: число байт=32 время=12мс TTL=57
Ответ от 93.184.216.34: число байт=32 время=16мс TTL=57
Превышен интервал ожидания для запроса.

Статистика Ping для 93.184.216.34:
    Пакетов: отправлено = 3, получено = 2, потеряно = 1
    (33% потерь)
Приблизительное время приема-передачи в мс:
    Минимальное = 12мсек, Максимальное = 16 мсек, Среднее = 14 мсек
"""


@contextmanager
def ping(data, effects=None):
    if MAC:
        script = data / "fake-ping"
        script.write_text('#!/bin/sh\ncd "$(dirname "$0")"\necho "$@" >>args.txt\ncat out.bin\nexit 1\n')
        script.chmod(0o755)
    else:
        script = data / "fake-ping.cmd"
        script.write_text('@echo off\n>>"%~dp0args.txt" echo %*\ntype "%~dp0out.bin"\nexit /b 1\n')
    with Port(BINS, LANE, "ping", data, effects, env={"TEZBAR_PORT_FIXTURE_PING": str(script)}) as port:
        yield port


def metadata(view):
    return {n["props"]["title"]: n["props"].get("text") for n in nodes(view["root"]["metadata"]) if n["props"].get("title")}


@windows_only
def test_ping_reads_translated_output_and_copies_it(data):
    raw = GOOD.replace("\n", "\r\n").encode("oem", "replace")
    (data / "out.bin").write_bytes(raw)
    with ping(data, {COPY: True}) as port:
        session, view = port.open("index", arguments={"domain": " https://example.com/page "})
        assert "answers" in markdown(view), view
        found = metadata(view)
        assert (found["Host"], found["Packet loss"], found["Average"], found["Fastest"], found["Slowest"],
                found["Standard deviation"]) == ("example.com", "33%", "14 ms", "12 ms", "16 ms", "2 ms"), found
        assert (data / "args.txt").read_text().split() == ["-n", "3", "example.com"]
        act(port, session, view, "Copy Output")
        assert port.calls[0][1]["text"].splitlines()[0] == raw.decode("oem").strip().splitlines()[0], port.calls


@windows_only
def test_ping_reports_silence_and_recovers(data):
    (data / "out.bin").write_bytes(b"Ping request could not find host example.com. Please check the name and try again.\r\n")
    with ping(data) as port:
        session, view = port.open("index", arguments={"domain": "example.com"})
        assert "does not answer" in markdown(view) and metadata(view)["Packet loss"] == "100%", view
        (data / "out.bin").write_bytes(b"Reply from 10.0.0.1: Destination host unreachable.\r\n"
                                       b"    Packets: Sent = 3, Received = 3, Lost = 0 (0% loss),\r\n")
        view = act(port, session, view, "Ping Again")
        assert "does not answer" in markdown(view), view
        (data / "out.bin").write_bytes(b"Reply from ::1: time<1ms\r\n    Packets: Sent = 3, Received = 3, Lost = 0 (0% loss),\r\n"
                                       b"    Minimum = 0ms, Maximum = 0ms, Average = 0ms\r\n")
        assert "example\\.com answers" in markdown(act(port, session, view, "Ping Again"))


def test_ping_never_passes_an_option_or_a_command(data):
    (data / "out.bin").write_bytes(b"")
    with ping(data) as port:
        for bad in ["-t", "/?", "--help", "a b", "a&calc.exe", "$(calc)", "%PATH%", "", "😀 !", "a" * 5000]:
            _, view = port.open("index", arguments={"domain": bad})
            assert "Nothing to ping" in markdown(view), (bad, view)
    assert not (data / "args.txt").exists(), "The ping program was started for an invalid host"


def test_ping_without_the_program(data):
    with Port(BINS, LANE, "ping", data, env={"TEZBAR_PORT_FIXTURE_PING": str(data / "missing.exe")}) as port:
        _, view = port.open("index", arguments={"domain": "example.com"})
        assert "could not be started" in markdown(view), view


@windows_only
def test_ping_with_the_real_program_on_this_computer(data):
    with Port(BINS, LANE, "ping", data) as port:
        _, view = port.open("index", arguments={"domain": "127.0.0.1"})
        assert "answers" in markdown(view) and metadata(view)["Packet loss"] == "0%", view


MAC_PING = """
if sys.argv[-1] == "silent.test":
    print("PING silent.test (10.0.0.9): 56 data bytes\\nRequest timeout for icmp_seq 0\\nRequest timeout for icmp_seq 1\\n")
    print("--- silent.test ping statistics ---\\n3 packets transmitted, 0 packets received, 100.0% packet loss")
    sys.exit(2)
if sys.argv[-1] == "missing.test":
    sys.exit("ping: cannot resolve missing.test: Unknown host")
print("PING example.com (93.184.216.34): 56 data bytes\\n64 bytes from 93.184.216.34: icmp_seq=0 ttl=57 time=12.000 ms")
print("Request timeout for icmp_seq 1\\n64 bytes from 93.184.216.34: icmp_seq=2 ttl=57 time=16.000 ms\\n")
print("--- example.com ping statistics ---\\n3 packets transmitted, 2 packets received, 33.3% packet loss")
print("round-trip min/avg/max/stddev = 12.000/14.000/16.000/2.000 ms")
"""


@mac_only
def test_mac_ping_reads_replies_silence_and_ipv6(data):
    tools = FakeTools(data, ping=MAC_PING, ping6=MAC_PING)
    with Port(BINS, LANE, "ping", data, {COPY: True}, env=tools.env) as port:
        session, view = port.open("index", arguments={"domain": " https://example.com/page "})
        found = metadata(view)
        assert "answers" in markdown(view) and (
            found["Host"], found["Packet loss"], found["Average"], found["Fastest"], found["Slowest"],
            found["Standard deviation"]) == ("example.com", "33%", "14 ms", "12 ms", "16 ms", "2 ms"), view
        act(port, session, view, "Copy Output")
        assert port.calls[0][1]["text"].startswith("PING example.com") and "stddev" in port.calls[0][1]["text"], port.calls
        _, view = port.open("index", arguments={"domain": "silent.test"})
        assert "does not answer" in markdown(view) and metadata(view)["Packet loss"] == "100%", view
        _, view = port.open("index", arguments={"domain": "missing.test"})
        assert "Unknown host" in markdown(view) and "does not answer" in markdown(view), view
        port.open("index", arguments={"domain": "2001:db8::1"})
        assert tools.calls() == [["ping", "-c", "3", "example.com"], ["ping", "-c", "3", "silent.test"],
                                 ["ping", "-c", "3", "missing.test"], ["ping6", "-c", "3", "2001:db8::1"]], tools.calls()
    with Port(BINS, LANE, "ping", data) as port:
        assert "could not be started" in markdown(port.open("index", arguments={"domain": "127.0.0.1"})[1])


if __name__ == "__main__":
    run(globals())
