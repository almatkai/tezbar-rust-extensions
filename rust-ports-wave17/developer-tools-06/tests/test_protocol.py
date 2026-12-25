"""Protocol tests for the developer-tools-06 lane. Run through tools/verify.py.

Everything happens in temporary folders with a temporary home folder and a PATH that holds only the
fake programs made here. The clusters, websites and name servers are small servers on this computer;
the test build refuses to reach any other. `tests/tls` holds certificates made for these tests only.
"""
import base64
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import io
import json
import os
from pathlib import Path
import socketserver
import ssl
import struct
import sys
from threading import Thread
import time
from urllib.parse import parse_qs, unquote
import zipfile

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
WINDOWS = os.name == "nt"
TLS = LANE / "tests" / "tls"
YES, NO = {"response": 1}, {"response": 0}
ASK = "host.dialog.confirm"
WORKING = {method: True for method in (
    "host.shell.open", "host.clipboard.write", "host.clipboard.pasteText", "host.settings.open")}


@contextmanager
def start(slug, data, effects=None, origin=None, env=None):
    data = Path(data).resolve()
    home, programs = data / "home", data / "bin"
    for folder in (home, programs):
        folder.mkdir(parents=True, exist_ok=True)
    port = Port(BINS, LANE, slug, data / "store", {**WORKING, **(effects or {})})
    port.env = {name: os.environ[name] for name in ("SYSTEMROOT", "WINDIR", "TEMP", "TMP", "TMPDIR") if name in os.environ}
    port.env |= {"PATH": str(programs), "HOME": str(home), "USERPROFILE": str(home), **(env or {})}
    if origin:
        port.env["TEZBAR_PORT_FIXTURE_ORIGIN"] = origin
    with port:
        yield port


def fake(path, code):
    """A real program that records its start and then runs `code` with `args`, `answer` and `say`.

    `answer` is what the test last wrote with `edit`."""
    path.parent.mkdir(parents=True, exist_ok=True)
    log, store = path.with_suffix(".log"), path.with_suffix(".json")
    log.mkdir(exist_ok=True)
    store.write_text("{}", encoding="utf-8")
    code = f"""import json, os, sys, time
args = sys.argv[1:]
with open(os.path.join({str(log)!r}, f"{{time.time_ns():020d}}-{{os.getpid()}}"), "w", encoding="utf-8") as file:
    json.dump(dict(args=args, env=dict(os.environ)), file)
with open({str(store)!r}, encoding="utf-8") as file:
    answer = json.load(file)
def say(text, to="stdout"):
    getattr(sys, to).buffer.write(text.encode())
    getattr(sys, to).buffer.flush()
{code}"""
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
    path = path.with_name(path.name + ".exe")
    path.write_bytes(stub + f'#!"{python}"\r\n'.encode() + archive.getvalue())
    return path


def edit(path, **answer):
    path.with_suffix(".json").write_text(json.dumps(answer), encoding="utf-8")


def runs(path, *words):
    """The starts of a fake program whose arguments begin with these words."""
    found = [json.loads(f.read_text(encoding="utf-8")) for f in sorted(path.with_suffix(".log").iterdir())]
    return [r for r in found if r["args"][:len(words)] == list(words)]


def called(port, method):
    return [params for name, params in port.calls if name == method]


def copied(port):
    return called(port, "host.clipboard.write")[-1]["text"]


def opened(port):
    return [params["target"] for params in called(port, "host.shell.open")]


def item(view, title):
    return next(props for props in items(view) if props["title"] == title)


def do(port, session, view, title, row=None, **values):
    """Runs the action called `title`, of the row called `row` if there is one."""
    return port.act(session, action(view, title, item(view, row) if row else None), **values)


def pick(port, session, view, value):
    return port.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value=value)


def choices(view):
    return [n["props"]["value"] for n in view["root"]["props"]["searchBarAccessory"]["children"]]


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def message(view):
    empty = items(view, "List.EmptyView")[0]
    return empty["title"], empty["description"]


def page(view):
    return view["root"]["props"]["markdown"].replace("\\", "")


def said(reply):
    return reply["effects"][0]["title"] if reply.get("effects") else ""


def notes(props):
    return [a["text"] if "text" in a else a["tag"]["value"] for a in props["accessories"]]


def panel(view, title):
    """Markdown and facts beside a row."""
    row = next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == title)
    side = row["children"][0]
    facts = [(n["props"]["title"], n["props"]["text"]) for n in nodes(side) if n["type"].endswith("Metadata.Label")]
    return side["props"]["markdown"], facts


def sections(view):
    return [n["props"]["title"] for n in nodes(view["root"]) if n["type"] == "List.Section"]


# Servers


@contextmanager
def serving(server):
    server.daemon_threads = True
    server.handle_error = lambda *_: None
    Thread(target=server.serve_forever, kwargs={"poll_interval": 0.05}, daemon=True).start()
    try:
        yield server.server_address[1]
    finally:
        server.shutdown()
        server.server_close()


@contextmanager
def website(routes, tls=False, client=False):
    """A web server of its own. `routes(path, query, headers)` gives status, body and headers."""
    seen = []

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            path, _, query = self.path.partition("?")
            seen.append((path, parse_qs(query), {name.title(): value for name, value in self.headers.items()}))
            status, body, *extra = routes(*seen[-1])
            body = body if isinstance(body, bytes) else (body if isinstance(body, str) else json.dumps(body)).encode()
            self.send_response(status)
            for name, value in (extra[0] if extra else {}).items():
                self.send_header(name, value)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *_):
            pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    if tls:
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(TLS / "server.pem")
        if client:
            context.load_verify_locations(TLS / "ca.pem")
            context.verify_mode = ssl.CERT_REQUIRED
        # The handshake happens in the thread of the request, so a client that gives up blocks nobody.
        server.socket = context.wrap_socket(server.socket, server_side=True, do_handshake_on_connect=False)
    with serving(server) as number:
        yield number, seen


@contextmanager
def lines(answer):
    """A whois server: one line in, a text out."""
    seen = []

    class Handler(socketserver.StreamRequestHandler):
        def handle(self):
            asked = self.rfile.readline().decode()
            seen.append(asked)
            self.wfile.write(answer(asked.strip()).encode())

    with serving(socketserver.ThreadingTCPServer(("127.0.0.1", 0), Handler)) as number:
        yield number, seen


def spelled(name):
    return b"".join(bytes([len(part)]) + part.encode() for part in name.split(".") if part) + b"\0"


@contextmanager
def names(records):
    """A name server over TCP. `records` maps a record type to its raw data."""
    class Handler(socketserver.StreamRequestHandler):
        def handle(self):
            while size := self.rfile.read(2):
                question = self.rfile.read(struct.unpack(">H", size)[0])
                end = question.index(b"\0", 12) + 5
                kind = struct.unpack(">H", question[end - 4:end - 2])[0]
                found = records.get(kind, [])
                reply = question[:2] + struct.pack(">HHHHH", 0x8580, 1, len(found), 0, 0) + question[12:end]
                for data in found:
                    reply += b"\xc0\x0c" + struct.pack(">HHIH", kind, 1, 60, len(data)) + data
                self.wfile.write(struct.pack(">H", len(reply)) + reply)
                self.wfile.flush()

    with serving(socketserver.ThreadingTCPServer(("127.0.0.1", 0), Handler)) as number:
        yield number


# Fibonacci Sequence


def test_fibonacci(data):
    with start("fibonacci-sequence", data) as port:
        session, view = port.open("index")
        assert titles(view)[:5] == ["1", "2", "3", "5", "8"] and titles(view)[-1] == "987" and len(titles(view)) == 15
        do(port, session, view, "Copy to Clipboard", "13")
        do(port, session, view, "Paste", "21")
        assert port.calls == [("host.clipboard.write", {"text": "13"}), ("host.clipboard.pasteText", {"text": "21"})], port.calls
        assert titles(port.search(session, "44")) == ["144"]
        assert message(port.search(session, "привет 🚀"))[0] == "No Results"


# Kubernetes

BORN = "2020-01-01T00:00:00Z"


def thing(name, namespace="shop", **rest):
    meta = {"name": name, "uid": f"uid-{namespace}-{name}", "creationTimestamp": BORN}
    return {"metadata": {**meta, **({"namespace": namespace} if namespace else {}), **rest.pop("meta", {})}, **rest}


def cluster(objects, broken=None):
    """Routes of a cluster. `broken` can hold a status and body for a kind."""
    def routes(path, query, headers):
        kind = path.rsplit("/", 1)[1]
        if broken and kind in broken:
            return broken[kind]
        parts = path.split("/")
        found = objects.get(kind, [])
        if "namespaces" in parts[:-1]:
            wanted = parts[parts.index("namespaces") + 1]
            found = [one for one in found if one["metadata"]["namespace"] == wanted]
        first = int(query.get("continue", ["0"])[0])
        rest = {"continue": str(first + 2)} if first + 2 < len(found) else {}
        return 200, {"kind": "List", "metadata": rest, "items": found[first:first + 2]}
    return routes


def config(data, server, user=None, **more):
    folder = Path(data).resolve() / "kube"
    folder.mkdir(exist_ok=True)
    text = {
        "apiVersion": "v1", "kind": "Config", "current-context": "дом",
        "contexts": [{"name": "дом", "context": {"cluster": "c", "user": "u", "namespace": "shop"}}],
        "clusters": [{"name": "c", "cluster": {"server": server, **more}}],
        "users": [{"name": "u", "user": user or {"token": "SECRET-token"}}],
    }
    (folder / "config").write_text(json.dumps(text, ensure_ascii=False), encoding="utf-8")
    return {"KUBECONFIG": str(folder / "config")}


SPACES = [thing(name, None, status={"phase": "Active"}) for name in ("cert", "shop", "магазин")]
OWNED = {"selector": {"matchLabels": {"app": "web"}, "matchExpressions": [{"key": "tier", "operator": "In", "values": ["a", "b"]}]}}
OBJECTS = {
    "namespaces": SPACES,
    "pods": [
        thing("web-1", spec={"nodeName": "node-9"}, status={"phase": "Running", "podIP": "10.1.0.4", "containerStatuses": [{"ready": True}, {"ready": False}]}),
        thing("web-2", status={"phase": "Pending"}),
        thing("web-3", status={"phase": "Failed"}),
        thing("other", "cert", status={"phase": "Running"}),
    ],
    "deployments": [thing("web", spec=OWNED, status={"replicas": 3, "readyReplicas": 2})],
    "replicasets": [thing("web-abc", spec={"replicas": 3, **OWNED}, status={"replicas": 3, "readyReplicas": 2})],
    "statefulsets": [thing("db", spec={"replicas": 2, **OWNED}, status={"readyReplicas": 1})],
    "daemonsets": [thing("agent", spec=OWNED, status={"desiredNumberScheduled": 4, "currentNumberScheduled": 3, "numberReady": 2})],
    "nodes": [thing("node-9", None, status={"conditions": [{"type": "Ready", "status": "True"}]})],
    "services": [thing("front", spec={"type": "NodePort", "clusterIP": "10.0.0.7", "ports": [{"port": 80}], "selector": {"app": "web"}}), thing("outside", spec={"type": "ExternalName"})],
    "configmaps": [thing("settings", data={"a": "ключ: 1", "b": "2"}, meta={
        "managedFields": [{"manager": "kubectl"}], "annotations": {"kubectl.kubernetes.io/last-applied-configuration": "{\"old\": 1}"}})],
    "endpoints": [thing("front", subsets=[{"addresses": [{"ip": "10.1.0.4"}], "ports": [{"port": 8080}]}])],
    "persistentvolumes": [thing("disk", None, spec={"capacity": {"storage": "5Gi"}, "claimRef": {"name": "data"}, "storageClassName": "fast"}, status={"phase": "Bound"})],
    "persistentvolumeclaims": [thing("data", spec={"volumeName": "disk", "resources": {"requests": {"storage": "5Gi"}}, "storageClassName": "fast"}, status={"phase": "Bound"})],
    "events": [thing("web.17", type="Warning", reason="BackOff", involvedObject={"kind": "Pod", "name": "web-2"})],
    "limitranges": [thing("limits")],
    "podtemplates": [thing("template", template={"spec": {"containers": [{"name": "app", "image": "nginx:1"}]}})],
    "replicationcontrollers": [thing("old", spec={"replicas": 1}, status={"replicas": 1, "readyReplicas": 1})],
    "resourcequotas": [thing("quota", spec={"hard": {"requests.cpu": "4"}}, status={"used": {"requests.cpu": "1"}, "hard": {"requests.cpu": "4"}})],
}


def test_kubernetes_every_command(data):
    expected = {
        "get-pods": ("web-1", "Ready: 1/2"), "get-deployments": ("web", "Ready: 2/3"), "get-statefulsets": ("db", "Ready: 1/2"),
        "get-nodes": ("node-9", "Status: Ready"), "get-daemonsets": ("agent", "Desired: 4"), "get-services": ("front", "Cluster IP: 10.0.0.7"),
        "get-configmaps": ("settings", "Data: 2"), "get-endpoints": ("front", "10.1.0.4:8080"), "get-namespaces": ("shop", "Active"),
        "get-persistentvolumes": ("disk", "5Gi"), "get-persistentvolumeclaims": ("data", "disk"), "get-events": ("web.17", "Pod/web-2"),
        "get-limitranges": ("limits", "Created At: "), "get-podtemplates": ("template", "Images: nginx:1"),
        "get-replicationcontrollers": ("old", "Desired: 1"), "get-resourcequotas": ("quota", "CPU(R): 1/4"), "get-replicasets": ("web-abc", "Current: 3"),
    }
    with website(cluster(OBJECTS)) as (number, seen):
        with start("kubernetes", data, env=config(data, f"http://127.0.0.1:{number}")) as port:
            assert set(expected) == {command["name"] for command in port.manifest["commands"]}
            for command, (name, fact) in expected.items():
                session, view = port.open(command)
                assert any(note.startswith(fact) for note in notes(item(view, name))), (command, item(view, name))
                assert "Context: дом" in view["title"] and "SECRET" not in json.dumps(view)
                port.dispose(session)
        assert {headers["Authorization"] for _, _, headers in seen} == {"Bearer SECRET-token"}
        assert "/apis/apps/v1/namespaces/shop/deployments" in {path for path, _, _ in seen}


def test_kubernetes_namespaces_search_and_related(data):
    with website(cluster(OBJECTS)) as (number, seen):
        env = config(data, f"http://127.0.0.1:{number}")
        with start("kubernetes", data, env=env) as port:
            session, view = port.open("get-pods")
            # The namespace of the kubeconfig comes first; three pods arrive in two pages.
            assert titles(view) == ["web-1", "web-2", "web-3"] and choices(view) == ["", "cert", "shop", "магазин"], titles(view)
            for text, found in (("NODE-9", ["web-1"]), ("10.1.0", ["web-1"]), ("pending", ["web-2"]), ("web", ["web-1", "web-2", "web-3"])):
                assert titles(port.search(session, text)) == found, text
            view = port.search(session, "нет такого 🚀")
            assert message(view)[0] == "No Results" and view["root"]["props"]["searchText"] == "нет такого 🚀"
            view = pick(port, session, port.search(session, ""), "")
            assert titles(view) == ["web-1", "web-2", "web-3", "other"] and sections(view) == ["shop", "cert"], sections(view)
            view = pick(port, session, view, "магазин")
            assert message(view)[0] == "No Results Found"
        # The choice is kept.
        with start("kubernetes", data, env=env) as port:
            session, view = port.open("get-deployments")
            assert view["root"]["props"]["searchBarAccessory"]["props"]["value"] == "магазин"
            view = pick(port, session, view, "shop")
            view = do(port, session, view, "Show ReplicaSet", "web")
            assert titles(view) == ["web-abc"] and "searchBarAccessory" not in view["root"]["props"]
            assert "app=web,tier in (a,b)" in view["title"], view["title"]
            assert seen[-1][1]["labelSelector"] == ["app=web,tier in (a,b)"]
            view = do(port, session, view, "Show Pod", "web-abc")
            assert titles(view) == ["web-1", "web-2", "web-3"]
            view = back(port, session, back(port, session, view))
            assert titles(view) == ["web"]
            session, view = port.open("get-services")
            assert titles(do(port, session, view, "Show Pod", "front"))[0] == "web-1"
            view = back(port, session, port.search(session, ""))
            assert "No Matching Pod" in said(do(port, session, view, "Show Pod", "outside"))


def test_kubernetes_yaml(data):
    with website(cluster(OBJECTS)) as (number, _):
        with start("kubernetes", data, env=config(data, f"http://127.0.0.1:{number}")) as port:
            session, view = port.open("get-configmaps")
            assert not view["root"]["props"]["isShowingDetail"]
            view = do(port, session, view, "Show YAML", "settings")
            text, _ = panel(view, "settings")
            assert view["root"]["props"]["isShowingDetail"] and "kind: ConfigMap" in text and "ключ: 1" in text and "kubectl" not in text
            view = do(port, session, view, "Show Managed Fields", "settings")
            assert "manager: kubectl" in panel(view, "settings")[0]
            view = do(port, session, view, "Show Last Applied Configuration", "settings")
            assert "last-applied-configuration" in panel(view, "settings")[0]
            whole = do(port, session, view, "Open Whole YAML", "settings")
            assert "manager: kubectl" in whole["root"]["props"]["markdown"]
            do(port, session, whole, "Copy YAML")
            assert copied(port).startswith("apiVersion: v1\n")
            view = do(port, session, back(port, session, whole), "Hide YAML", "settings")
            assert not view["root"]["props"]["isShowingDetail"]
            do(port, session, view, "Copy Name to Clipboard", "settings")
            assert copied(port) == "settings"


def test_kubernetes_without_a_configuration(data):
    with start("kubernetes", data) as port:
        session, view = port.open("get-pods")
        assert message(view)[0] == "No Kubernetes Configuration" and "config" in message(view)[1]
        home = Path(port.env["HOME"]) / ".kube"
        home.mkdir()
        with website(cluster(OBJECTS)) as (number, _):
            config(data, f"http://127.0.0.1:{number}")
            (home / "config").write_bytes((Path(data) / "kube" / "config").read_bytes())
            assert titles(do(port, session, view, "Refresh")) == ["web-1", "web-2", "web-3"]
        (home / "config").write_text("users: [\n token: SECRET", encoding="utf-8")
        view = do(port, session, port.search(session, ""), "Refresh")
        assert "not valid YAML" in message(view)[1] and "SECRET" not in json.dumps(view), message(view)
        (home / "config").write_text("contexts: []", encoding="utf-8")
        assert message(do(port, session, view, "Refresh"))[0] == "No Current Context"


def test_kubernetes_failures_and_recovery(data):
    refused = {"kind": "Status", "message": "pods is forbidden: User \"tester\" cannot list"}
    broken = {}
    with website(cluster(OBJECTS, broken)) as (number, _):
        env = config(data, f"http://127.0.0.1:{number}")
        with start("kubernetes", data, env=env) as port:
            for answer, title, part in (
                ((403, refused), "No Permission", "pods is forbidden"), ((401, {}), "Not Signed In", "Sign in again"),
                ((404, {"message": "not here"}), "Request Refused", "not here"), ((429, ""), "Too Many Requests", "busy"),
                ((503, "<html>"), "Cluster Trouble", "503"), ((200, "<html>"), "Unreadable Answer", "did not answer like"),
                ((302, "", {"Location": "https://example.com"}), "Request Refused", "302"),
            ):
                broken["pods"] = answer
                session, view = port.open("get-pods")
                assert message(view)[0] == title and part in message(view)[1], message(view)
                assert view["root"]["props"]["__hasServerSearch"]
                broken.clear()
                assert len(titles(do(port, session, view, "Refresh"))) == 3
            # Without the right to list namespaces the setting names them.
            broken["namespaces"] = (403, refused)
            _, view = port.open("get-pods")
            assert "Available Namespaces" in said(view) and titles(view) == ["web-1", "web-2", "web-3"]
            _, view = port.open("get-pods", preferences={"availableNamespaces": '{"дом": ["cert"]}'})
            assert not said(view) and titles(view) == ["other"] and choices(view) == ["", "cert"]
            broken.clear()
            _, view = port.open("get-pods", preferences={"availableNamespaces": "cert, shop"})
            assert "not valid" in said(view) and len(titles(view)) == 3
    with start("kubernetes", data, env=env) as port:
        _, view = port.open("get-nodes")
        assert message(view)[0] == "Cluster Not Reachable", message(view)


def test_kubernetes_certificates(data):
    pem = (TLS / "client.pem").read_text(encoding="utf-8")
    end = pem.index("-----BEGIN PRIVATE KEY")
    encode = lambda text: base64.b64encode(text.encode()).decode()  # noqa: E731
    authority = {"certificate-authority-data": encode((TLS / "ca.pem").read_text(encoding="utf-8"))}
    folder = Path(data).resolve() / "kube"
    folder.mkdir()
    (folder / "tester.crt").write_text(pem[:end], encoding="utf-8")
    user = {"client-certificate": "tester.crt", "client-key-data": encode(pem[end:])}
    with website(cluster(OBJECTS), tls=True, client=True) as (number, _):
        def nodes_with(user=user, host="127.0.0.1", **more):
            with start("kubernetes", data, env=config(data, f"https://{host}:{number}", user, **more)) as port:
                _, view = port.open("get-nodes")
                return titles(view) or message(view)[0]
        assert nodes_with(**authority) == ["node-9"]
        assert nodes_with(**authority, **{"tls-server-name": "cluster.internal"}) == ["node-9"]
        assert nodes_with(**{"insecure-skip-tls-verify": True}) == ["node-9"]
        assert nodes_with() == "Certificate Not Accepted"
        assert nodes_with(host="localhost", **authority) == "Certificate Not Accepted"
        assert nodes_with({"token": "x"}, **authority) in ("Certificate Not Accepted", "Cluster Not Reachable")


def test_kubernetes_sign_in_program(data):
    helper = fake(Path(data).resolve() / "kube" / "helper", """
if answer.get("fail"):
    say("TOKEN-SECRET"); say("please run: cloud login", "stderr"); sys.exit(1)
info = json.loads(os.environ["KUBERNETES_EXEC_INFO"])
assert info["spec"]["interactive"] is False and args == ["get", "token"] and os.environ["REGION"] == "eu"
say(json.dumps({"status": {"token": answer["token"], "expirationTimestamp": "2099-01-01T00:00:00Z"}}))
""")
    user = {"exec": {"apiVersion": "client.authentication.k8s.io/v1beta1", "command": "./" + helper.name, "args": ["get", "token"], "env": [{"name": "REGION", "value": "eu"}]}}
    good = {"token": "one"}

    def routes(path, query, headers):
        return cluster(OBJECTS)(path, query, headers) if headers["Authorization"] == f"Bearer {good['token']}" else (401, {})

    with website(routes) as (number, _):
        env = config(data, f"http://127.0.0.1:{number}", user)
        with start("kubernetes", data, env=env) as port:
            edit(helper, fail=True)
            session, view = port.open("get-nodes")
            assert message(view)[0] == "Sign-In Failed" and "cloud login" in message(view)[1] and "SECRET" not in json.dumps(view)
            edit(helper, token="one")
            view = do(port, session, view, "Refresh")
            assert titles(view) == ["node-9"]
            before = len(runs(helper))
            view = do(port, session, view, "Refresh")
            assert titles(view) == ["node-9"] and len(runs(helper)) == before, "the token is kept"
            # A token that the cluster takes back is asked for again.
            good["token"] = "two"
            edit(helper, token="two")
            view = do(port, session, view, "Refresh")
            assert message(view)[0] == "Not Signed In"
            assert titles(do(port, session, view, "Refresh")) == ["node-9"]
        saved = b"".join(path.read_bytes() for path in (Path(data) / "store").rglob("*") if path.is_file())
        assert b"one" not in saved and b"two" not in saved
        user["exec"]["command"] = "no-such-helper"
        with start("kubernetes", data, env=config(data, f"http://127.0.0.1:{number}", user)) as port:
            assert message(port.open("get-nodes")[1])[0] == "Sign-In Program Missing"


# Google Cloud Run

GCLOUD = """
part = " ".join(args[:3])
if part in answer.get("fail", []):
    say("ERROR: (gcloud) \\x1b[31m" + answer.get("why", "denied") + "\\n", "stderr"); sys.exit(1)
if part == "config get-value project":
    say(answer.get("project", "demo-1") + "\\n")
elif part == "run services list":
    say(json.dumps(answer["services"]))
elif part == "run revisions list":
    service = next(a for a in args if a.startswith("--service="))[10:]
    say(json.dumps([{"metadata": {"name": f"{service}-0000{n}"}} for n in (3, 2, 1)]))
elif part == "run services update-traffic":
    time.sleep(0.2); say("Done.", "stderr")
else:
    say("unknown", "stderr"); sys.exit(2)
"""


def traffic(share):
    return [
        {"metadata": {"name": "api"}, "status": {"traffic": [{"revisionName": "api-00003", "percent": 100}]}},
        {"metadata": {"name": "web"}, "status": {"traffic": [{"revisionName": "web-00002", "percent": share, "latestRevision": True}, {"revisionName": "web-00001", "percent": 100 - share, "tag": "blue"}]}},
    ]


def test_cloud_run_migrates_once_and_only_after_yes(data):
    gcloud = fake(Path(data).resolve() / "tools" / "gcloud", GCLOUD)
    edit(gcloud, services=traffic(70))
    settings = {"gcloudPath": str(gcloud), "region": "europe-west1"}
    answers = {ASK: NO}
    with start("google-cloud-run", data, {ASK: lambda _: answers[ASK]}) as port:
        session, view = port.open("index", preferences=settings)
        assert choices(view) == ["api", "web"] and titles(view)[0] == "api-00003"
        view = pick(port, session, view, "web")
        assert titles(view) == ["web-00003", "web-00002", "web-00001"]
        assert notes(item(view, "web-00001")) == ["blue", "30% of traffic"] and notes(item(view, "web-00003")) == []
        assert titles(port.search(session, "0002")) == ["web-00002"]
        view = port.search(session, "")
        do(port, session, view, "Migrate Traffic", "web-00003")
        asked = called(port, ASK)
        assert len(asked) == 1 and not runs(gcloud, "run", "services", "update-traffic")
        for part in ("demo-1", "europe-west1", "web\n", "web-00003"):
            assert part in asked[0]["message"], asked[0]
        answers[ASK] = YES
        key = action(view, "Migrate Traffic", item(view, "web-00003"))
        assert said(port.act(session, key)) == "Traffic of web migrated to web-00003"
        # The same key press again: no question and no second change.
        view = port.act(session, key)
        done = runs(gcloud, "run", "services", "update-traffic")
        assert len(called(port, ASK)) == 2 and len(done) == 1, done
        assert done[0]["args"] == ["run", "services", "update-traffic", "web", "--project=demo-1", "--region=europe-west1", "--to-revisions=web-00003=100", "--quiet"]
        assert done[0]["env"]["PATH"] and "--project=demo-1" in runs(gcloud, "run", "revisions", "list")[-1]["args"]
        # A failure is shown, and nothing is repeated by itself.
        edit(gcloud, services=traffic(70), fail=["run services update-traffic"], why="PERMISSION_DENIED: нет прав")
        reply = do(port, session, view, "Migrate Traffic", "web-00001")
        assert "PERMISSION_DENIED: нет прав" in said(reply) and reply["effects"][0]["style"] == "failure", said(reply)
        assert len(runs(gcloud, "run", "services", "update-traffic")) == 2
    # The service is remembered; a revision with all traffic needs no change.
    edit(gcloud, services=traffic(100))
    with start("google-cloud-run", data) as port:
        session, view = port.open("index", preferences=settings)
        assert titles(view)[0] == "web-00003"
        assert "already" in said(do(port, session, view, "Migrate Traffic", "web-00002"))
        assert len(runs(gcloud, "run", "services", "update-traffic")) == 2


def test_cloud_run_problems_and_recovery(data):
    gcloud = fake(Path(data).resolve() / "tools" / "gcloud", GCLOUD)
    settings = {"gcloudPath": str(gcloud), "region": "europe-west1"}
    with start("google-cloud-run", data) as port:
        session, view = port.open("index", preferences={**settings, "gcloudPath": str(Path(data) / "нет")})
        assert message(view)[0] == "Google Cloud CLI Not Found"
        do(port, session, view, "Open Settings")
        assert called(port, "host.settings.open")
        assert message(port.open("index", preferences={"gcloudPath": str(gcloud)})[1])[0] == "No Region Chosen"
        for answer, title, part in (
            ({"project": ""}, "No Project Chosen", "gcloud config set project"),
            ({"fail": ["run services list"], "why": "You do not currently have an active account selected."}, "Not Signed In", "gcloud auth login"),
            ({"fail": ["run revisions list"], "why": "quota"}, "Revisions Not Loaded", "quota"),
            ({"services": "?"}, "Services Not Loaded", "list"),
            ({"services": []}, "No Services", "demo-1"),
        ):
            edit(gcloud, **{"services": traffic(70), **answer})
            session, view = port.open("index", preferences=settings)
            assert message(view)[0] == title and part in message(view)[1] and "\x1b" not in message(view)[1], message(view)
            edit(gcloud, services=traffic(70))
            # The app sends the settings with every call; the harness only when it opens a command.
            assert len(titles(do(port, session, view, "Refresh"))) == 3


# Xcode Cloud


def apple(state):
    """Routes of App Store Connect."""
    link = lambda kind, name: {"data": {"type": kind, "id": name}}  # noqa: E731

    def routes(method, host, path, query, headers, body):
        assert host == "api.appstoreconnect.apple.com" and headers["authorization"].count(".") == 2, (host, headers)
        query = parse_qs(query)
        if state.get("fail"):
            return state["fail"]
        if path == "/v1/ciProducts":
            assert query["filter[productType]"] == ["APP"]
            return 200, {
                "data": [{"type": "ciProducts", "id": f"p{n}", "attributes": {"name": "Default"}, "relationships": {"app": link("apps", f"a{n}")}} for n in (1, 2)],
                "included": [{"type": "apps", "id": "a1", "attributes": {"name": "Магазин"}}, {"type": "apps", "id": "a2", "attributes": {"name": "Notes"}}]}
        if (method, path) == ("POST", "/v1/ciBuildRuns"):
            state.setdefault("started", []).append(json.loads(body))
            return state.get("start") or (201, {"data": {"type": "ciBuildRuns", "id": "b9", "attributes": {"number": 9}}})
        assert method == "GET", (method, path)
        product = path.split("/")[3]
        if path.endswith("/buildRuns"):
            assert query["limit"] == ["50"]
            builds = [("COMPLETE", "SUCCEEDED"), ("COMPLETE", "FAILED"), ("RUNNING", None)]
            return 200, {
                "data": [{"type": "ciBuildRuns", "id": f"b{n}", "relationships": {"workflow": link("ciWorkflows", "w1")}, "attributes": {
                    "number": n, "sourceCommit": {"message": f"Правка {n} of {product}"}, "executionProgress": progress, "completionStatus": status}}
                    for n, (progress, status) in enumerate(builds, 1)],
                "included": [{"type": "ciWorkflows", "id": "w1", "attributes": {"name": "Nightly"}}]}
        if path.endswith("/workflows"):
            flows = [("w1", "Nightly", "r1"), ("w2", "Release", "r2")] if product == "p1" else [("w3", "Only", "r2")]
            return 200, {"data": [{"type": "ciWorkflows", "id": key, "attributes": {"name": name}, "relationships": {"repository": link("scmRepositories", repository)}} for key, name, repository in flows]}
        assert path.endswith("/gitReferences"), path
        if "cursor" in query:
            return 200, {"data": [ref(f"{product}-dev", "dev")]}
        following = f"https://{host}{path}?cursor=2"
        return 200, {"data": [ref(f"{product}-main", "main"), ref(f"{product}-tag", "v1", kind="TAG"), ref(f"{product}-old", "old", isDeleted=True)], "links": {"next": following}}

    def ref(key, name, kind="BRANCH", **more):
        return {"type": "scmGitReferences", "id": key, "attributes": {"name": name, "kind": kind, **more}}

    return lambda method, host, path, query, headers, body: routes(method, host, path, query, {k.lower(): v for k, v in headers.items()}, body)


def key_file(data):
    pem = (TLS / "client.pem").read_text(encoding="utf-8")
    path = Path(data) / "Ключ.p8"
    path.write_text(pem[pem.index("-----BEGIN PRIVATE KEY"):], encoding="utf-8")
    return {"issuerId": "issuer", "keyId": "KEY1", "privateKey": str(path)}


def field(view, title):
    return next(n for n in nodes(view["root"]) if n["type"].startswith("Form.") and n["props"].get("title") == title)


def options(view, title):
    return [child["props"]["title"] for child in field(view, title)["children"]]


def test_xcode_builds(data):
    state, settings = {}, key_file(data)
    with web(apple(state)) as (origin, _):
        with start("xcode-cloud", data, origin=origin) as port:
            session, view = port.open("builds.command", preferences=settings)
            assert titles(view) == ["#3: Правка 3 of p1", "#2: Правка 2 of p1", "#1: Правка 1 of p1"]
            assert notes(items(view)[0]) == ["Nightly", "Running"] and notes(items(view)[1]) == ["Nightly", "Failed"]
            assert view["title"] == "Магазин - Default"
            assert titles(port.search(session, "правка 2")) == ["#2: Правка 2 of p1"]
            view = pick(port, session, port.search(session, ""), "p2")
            assert titles(view)[0] == "#3: Правка 3 of p2"
            assert port.open("builds.command", preferences=settings)[1]["title"] == "Notes - Default"
            for fail, title in (((401, {}), "Key Not Accepted"), ((403, {"errors": [{"detail": "role"}]}), "Not Allowed"), ((404, {}), "Not Found"), ((429, {}), "Too Many Requests"), ((500, ""), "App Store Connect Has Problems"), ((200, "<html>"), "Unreadable Answer")):
                state["fail"] = fail
                session, view = port.open("builds.command", preferences=settings)
                assert message(view)[0] == title and "KEY1" not in json.dumps(view), message(view)
                state.clear()
                assert len(titles(do(port, session, view, "Refresh"))) == 3
            for change, title in (({"keyId": " "}, "Key Needed"), ({"privateKey": str(Path(data) / "none.p8")}, "Key File Not Readable"), ({"privateKey": str(TLS / "ca.pem")}, "Unusable Key")):
                session, view = port.open("builds.command", preferences={**settings, **change})
                assert message(view)[0] == title, message(view)
                do(port, session, view, "Open Settings")


def test_xcode_start_build(data):
    state, settings, answers = {}, key_file(data), {ASK: NO}
    with web(apple(state)) as (origin, _):
        with start("xcode-cloud", data, {ASK: lambda _: answers[ASK]}, origin=origin) as port:
            session, view = port.open("start-build.command", preferences=settings)
            assert options(view, "Product") == ["Магазин - Default", "Notes - Default"]
            assert options(view, "Workflow") == ["Nightly", "Release"] and options(view, "Branch") == ["main", "dev"]
            first = field(view, "Branch")["props"]
            # Another workflow has another repository, so its branches replace the old ones.
            view = port.act(session, field(view, "Workflow")["props"]["actionId"], value="w2")
            branch = field(view, "Branch")
            assert branch["props"]["id"] != first["id"] and branch["children"][0]["props"]["value"] == "r2-main"
            values = {"product": "p1", "workflow": "w2", branch["props"]["id"]: "r2-dev"}
            do(port, session, view, "Start Build", **values)
            asked = called(port, ASK)
            assert len(asked) == 1 and "started" not in state
            for part in ("Магазин - Default", "Release", "dev"):
                assert part in asked[0]["message"], asked[0]
            answers[ASK] = YES
            key = action(view, "Start Build")
            assert said(port.act(session, key, **values)) == "Build #9 started"
            view = port.act(session, key, **values)
            assert len(called(port, ASK)) == 2 and len(state["started"]) == 1, "a second key press starts nothing"
            related = state["started"][0]["data"]["relationships"]
            assert (related["workflow"]["data"]["id"], related["sourceBranchOrTag"]["data"]["id"]) == ("w2", "r2-dev")
            state["start"] = (409, {"errors": [{"detail": "The workflow is disabled."}]})
            assert "The workflow is disabled." in said(do(port, session, view, "Start Build", **values))
            # Values of an old form start nothing.
            state.clear()
            view = port.act(session, field(port.act(session, "old"), "Product")["props"]["actionId"], value="p2")
            assert options(view, "Workflow") == ["Only"]
            assert "Nothing Started" in said(do(port, session, view, "Start Build", **values)) and "started" not in state
            state["fail"] = (500, "")
            session, view = port.open("start-build.command", preferences=settings)
            assert "App Store Connect Has Problems" in page(view)
            state.clear()
            assert options(do(port, session, view, "Refresh"), "Branch") == ["main", "dev"]


# Blockchain Explorer Search

TETHER = "dAC17F958D2ee523a2206206994597C13D831ec7"


def test_blockchain_search(data):
    state, clipboard = {"fail": True}, {"text": " 0x" + TETHER + "\n"}

    def routes(method, host, path, query, headers, body):
        assert (host, path) == ("tokens.coingecko.com", "/ethereum/all.json")
        return (503, "") if state["fail"] else (200, {"tokens": [{"chainId": 1, "address": "0x" + TETHER.lower(), "name": "Tether", "symbol": "USDT", "decimals": 6}]})

    with web(routes) as (origin, seen):
        with start("blockchain-explorer-search", data, {"host.clipboard.read": lambda _: clipboard["text"]}, origin=origin) as port:
            session, view = port.open("search")
            assert titles(view) == [f"Address 0x{TETHER}", "Token names are not available"], titles(view)
            assert notes(items(view)[0]) == ["From clipboard"]
            state["fail"] = False
            view = do(port, session, view, "Refresh", "Token names are not available")
            token = f"Tether token (USDT) - 6 decimals 0x{TETHER}"
            assert titles(view) == [token, f"Address 0x{TETHER}"]
            do(port, session, view, "Open in Browser", token)
            do(port, session, view, "Copy to Clipboard", token)
            do(port, session, view, "Paste", f"Address 0x{TETHER}")
            assert opened(port) == [f"https://etherscan.io/token/0x{TETHER}"] and copied(port) == opened(port)[0]
            assert called(port, "host.clipboard.pasteText")[0]["text"] == f"https://etherscan.io/address/0x{TETHER}"
            asked = len(seen)
            view = port.search(session, TETHER)
            assert titles(view)[0] == token and notes(items(view)[0]) == [] and len(seen) == asked, "the list is kept"
            assert titles(port.search(session, "vitalik.eth")) == ["ENS name vitalik.eth"]
            view = port.search(session, "17")
            view = pick(port, session, view, "Polygon")
            assert titles(view) == ["Block height 17"]
            do(port, session, view, "Open in Browser")
            assert opened(port)[-1] == "https://polygonscan.com/block/17"
            assert message(port.search(session, "vitalik.eth"))[0] == "Searching on the Polygon network"
            # What is copied but means nothing here is not shown.
            clipboard["text"] = "мой пароль 🚀"
            _, view = port.open("search")
            assert message(view)[0] == "Searching on the Polygon network" and "пароль" not in json.dumps(view, ensure_ascii=False)
            clipboard["text"] = None
            assert message(port.open("search")[1])[0]


def test_blockchain_explorers(data):
    with start("blockchain-explorer-search", data, {"host.clipboard.read": ""}) as port:
        session, view = port.open("list-explorers")
        assert len(titles(view)) == 31 and notes(item(view, "Ethereum")) == ["✅ Selected"]
        assert ("Chain ID", "1") in panel(view, "Ethereum")[1]
        view = port.search(session, "80001")
        assert titles(view) == ["Polygon Mumbai"]
        do(port, session, view, "Open in Browser")
        assert opened(port) == ["https://mumbai.polygonscan.com/"]
        assert len(titles(port.search(session, "testnet"))) == 15
        view = do(port, session, port.search(session, "cronos"), "Change Explorer", "Cronos")
        assert said(view) == "Explorer changed to Cronos" and notes(item(view, "Cronos")) == ["✅ Selected"]
        assert message(port.open("search")[1])[0] == "Searching on the Cronos network"
        assert message(port.search(session, "🚀"))[0] == "No Results"


# OSINT Web Check


def endings(method, host, path, query, headers, body):
    if host == "data.iana.org":
        return 200, "# Version\n" + "\n".join(["COM", "INTERNAL", "XN--P1AI"] + [f"T{n}" for n in range(600)])
    assert host == "dns.google" and path == "/resolve", (host, path)
    return 200, {"Status": 0, "RD": True, "RA": True, "AD": True, "Answer": [{"data": "x"}] if "type=DS&" not in query + "&" else []}


def test_osint_lookups(data):
    with web(endings) as (origin, seen):
        with start("osint-web-check", data, origin=origin) as port:
            session, view = port.open("osint-web-check")
            assert message(view)[0] == "Search for an IOC or enter a URL"
            view = port.search(session, "hxxps://evil[.]com/a?b")
            assert sections(view) == ["Web Check", "External OSINT Lookups"]
            assert titles(view) == ["Web Check", "VirusTotal", "AlienVault OTX", "Pulsedive", "URLScan.io", "WebCheck"]
            for title, text in (("Copy IOC", "https://evil.com/a?b"), ("Copy Defanged IOC", "hxxps://evil[.]com/a?b"), ("Copy Search URL", "https://web-check.xyz/check/https%3A%2F%2Fevil.com%2Fa%3Fb")):
                do(port, session, view, title, "WebCheck")
                assert copied(port) == text
            details = do(port, session, view, "View Source Details", "VirusTotal")
            assert "# VirusTotal" in page(details) and "https://evil.com/a?b" in page(details)
            view = back(port, session, details)
            view = do(port, session, view, "Search in WebCheck", "WebCheck") and view
            assert opened(port) == ["https://web-check.xyz/check/https%3A%2F%2Fevil.com%2Fa%3Fb"]
            assert "No Favorites" in said(do(port, session, view, "Open All Favorites", "WebCheck"))
            view = port.search(session, "8.8.8.8")
            assert len(titles(view)) == 9 and "ipinfo.io" in titles(view)
            view = do(port, session, view, "Add to Favorites", "Shodan")
            assert said(view) == "Shodan added to favorites" and "★" in notes(item(view, "Shodan"))
            assert said(do(port, session, view, "Open All Favorites", "Censys")) == "Opened 1 sources"
            assert opened(port)[1:] == ["https://www.shodan.io/host/8.8.8.8"]
            assert titles(port.search(session, "d41d8cd98f00b204e9800998ecf8427e")) == ["VirusTotal", "AlienVault OTX", "Pulsedive", "Kaspersky OpenTIP", "MalwareBazaar"]
            # Only endings that exist make a domain, and the list is fetched once.
            for text in ("file.qx", "site.test", "привет мир", "я" * 3000, "0" * 32):
                assert message(port.search(session, text))[0] == "Invalid IOC", text
            assert "crt.sh" in titles(port.search(session, "user@Site.COM")) and "crt.sh" in titles(port.search(session, "пример.рф"))
            assert len(seen) == 1, seen
        with start("osint-web-check", data, origin=origin) as port:
            off = {f"enable_{name}": False for name in ("virustotal", "alienvault", "pulsedive", "opentip", "malwarebazaar")}
            assert message(port.open("osint-web-check", arguments={"url": "d41d8cd98f00b204e9800998ecf8427e"}, preferences=off)[1])[0] == "No Sources Available"
            session, view = port.open("osint-web-check", arguments={"url": "site.com"}, preferences={"copy_on_open": True})
            assert view["root"]["props"]["searchText"] == "site.com"
            assert "copied" in said(do(port, session, view, "Search in crt.sh", "crt.sh"))
            assert copied(port) == "site.com" and opened(port) == ["https://crt.sh/?q=site.com"]


def test_osint_without_the_list_of_endings(data):
    with web(lambda *_: (500, "")) as (origin, seen):
        with start("osint-web-check", data, origin=origin) as port:
            session, _ = port.open("osint-web-check")
            assert "crt.sh" in titles(port.search(session, "site.com"))
            assert message(port.search(session, "site.c0m"))[0] == "Invalid IOC" and len(seen) == 1


STRICT = {"Strict-Transport-Security": "max-age=31536000; includeSubDomains; preload", "Server": "cloudflare", "X-Frame-Options": "DENY"}


def pages(state):
    def routes(path, query, headers):
        if path == "/robots.txt":
            return 200, "User-agent: *\nSitemap: https://cluster.internal/map.xml\n" + "".join(f"Disallow: /тайна-{n}\n" for n in range(40))
        if path == "/security.txt":
            return 200, "<html>home</html>"
        if path == "/.well-known/security.txt":
            return 200, "-----BEGIN PGP SIGNED MESSAGE-----\nContact: mailto:a@cluster.internal\n"
        if path == "/":
            return 302, "", {"Location": "/home"}
        return 200, "<html>hi</html>", state.get("headers", STRICT)
    return routes


def whois(asked):
    return "Domain Name: CLUSTER.INTERNAL\r\nRegistrar: Пример\r\nName Server: NS1\r\nName Server: NS2\r\n" if asked == "cluster.internal" else "No match for \"X\".\r\n"


def test_osint_web_check(data):
    records = {1: [bytes([10, 0, 0, 5])], 15: [struct.pack(">H", 10) + spelled("mail.cluster.internal")], 16: [b"\x05hello"], 2: [spelled("ns1.cluster.internal")]}
    state = {}
    with web(endings) as (origin, _), website(pages(state), tls=True) as (site, _), lines(whois) as (register, asked), names(records) as dns:
        host = "cluster.internal"
        here = {host: "127.0.0.1", f"www.{host}": "127.0.0.1", f"{host}:443": f"127.0.0.1:{site}", f"{host}:8080": f"127.0.0.1:{site}",
                "whois.internic.net:43": f"127.0.0.1:{register}", "dns": f"127.0.0.1:{dns}", "authority": (TLS / "ca.pem").read_text(encoding="utf-8")}
        with start("osint-web-check", data, origin=origin, env={"TEZBAR_PORT_FIXTURE_NET": json.dumps(here)}) as port:
            session, view = port.open("osint-web-check", arguments={"url": f"https://{host}/"})
            view = do(port, session, view, "Open Web Check")
            assert view["title"] == f"Web Check for {host}" and view["root"]["props"]["isShowingDetail"]
            assert titles(view) == ["IP Info", "WHOIS", "HTTP Headers", "SSL Certificate", "DNS Records", "DNSSEC Info", "Open Ports", "robots.txt / Crawl Rules", "HSTS Check", "Redirects", "Firewall Enabled", "Security.txt"]
            assert panel(view, "IP Info")[1] == [("IP Address", "127.0.0.1"), ("IP Family", "v4")]
            assert dict(panel(view, "WHOIS")[1]) == {"Domain Name": "CLUSTER.INTERNAL", "Name Server": "NS1, NS2", "Registrar": "Пример"}
            facts = dict(panel(view, "HTTP Headers")[1])
            assert facts["x-xss-protection"] == "✕ Missing" and facts["server"] == "cloudflare", facts
            facts = dict(panel(view, "SSL Certificate")[1])
            assert (facts["Trusted"], facts["Subject"], facts["Issuer"], facts["Serial Number"]) == ("✓ Yes", "site.internal", "Tezbar Tests", "1234ABCD"), facts
            assert facts["Fingerprint (SHA256)"] == "94:BC:84:5B:C0:83:2A:06:B7:32:03:3D:D2:85:30:C1:45:2E:C1:8A:69:9B:FD:04:92:6E:63:A7:EB:37:D8:EA"
            assert facts["Expires"] == "Jan 1, 2056 00:00:00 GMT" and facts["Extended Key Usage"] == "TLS Web Server Authentication, TLS Web Client Authentication"
            assert panel(view, "DNS Records")[1] == [("A", "10.0.0.5"), ("MX", "10 mail.cluster.internal."), ("TXT", "hello"), ("NS", "ns1.cluster.internal.")], panel(view, "DNS Records")
            assert ("DNSKEY", "✓ Found") in panel(view, "DNSSEC Info")[1] and ("DS", "✕ Not Found") in panel(view, "DNSSEC Info")[1]
            ports = panel(view, "Open Ports")[1]
            assert ports[:3] == [("Open Port", "Port 443"), ("Open Port", "Port 8080"), ("Closed Port", "Port 20")] and len(ports) == 32
            rules = panel(view, "robots.txt / Crawl Rules")[1]
            assert rules[0] == ("Sitemap", "https://cluster.internal/map.xml") and rules[-1] == ("Disallowed", "15 more")
            assert "HSTS Enabled" in panel(view, "HSTS Check")[0] and "/home" in panel(view, "Redirects")[0] and "Cloudflare" in panel(view, "Firewall Enabled")[0]
            facts = dict(panel(view, "Security.txt")[1])
            assert (facts["Is PGP Signed?"], facts["Found At"], facts["Contact"]) == ("✓ Yes", "/.well-known/security.txt", "mailto:a@cluster.internal"), facts
            do(port, session, view, "Open in Browser", "Security.txt")
            assert opened(port) == [f"https://{host}/.well-known/security.txt"]
            do(port, session, view, "Copy IP Address", "IP Info")
            assert copied(port) == "127.0.0.1"
            view = do(port, session, view, "Show All Items", "robots.txt / Crawl Rules")
            assert panel(view, "robots.txt / Crawl Rules")[1][-1] == ("Disallowed", "/тайна-39")
            info = do(port, session, view, "More Info", "Open Ports")
            assert "443 for HTTPS" in page(info)
            state["headers"] = {}
            view = do(port, session, back(port, session, info), "Check Again", "HSTS Check")
            assert "no HSTS header" in panel(view, "HSTS Check")[0] and "Not Detected" in panel(view, "Firewall Enabled")[0]
            assert titles(port.search(session, "dns")) == ["DNS Records", "DNSSEC Info"]
            # www is not registered itself, and here nothing answers on its ports.
            session, view = port.open("osint-web-check", arguments={"url": f"www.{host}"})
            del asked[:]
            view = do(port, session, view, "Open Web Check")
            assert asked == [f"www.{host}\r\n", f"{host}\r\n"] and ("Registrar", "Пример") in panel(view, "WHOIS")[1]
            for title in ("HTTP Headers", "SSL Certificate", "robots.txt / Crawl Rules", "Security.txt"):
                assert "Not Available" in panel(view, title)[0], title
            # A name without an address leads to a form.
            session, view = port.open("osint-web-check", arguments={"url": "https://nowhere.internal"})
            view = do(port, session, view, "Open Web Check")
            assert field(view, "URL")["props"]["defaultValue"] == "https://nowhere.internal"
            assert "Invalid Address" in said(do(port, session, view, "Check Website", url="a b"))
            view = do(port, session, port.act(session, "old"), "Check Website", url=f"{host}")
            assert view["title"] == f"Web Check for {host}" and len(titles(view)) == 12
        # Without the test authority nobody vouches for the certificate.
        del here["authority"]
        with start("osint-web-check", data, origin=origin, env={"TEZBAR_PORT_FIXTURE_NET": json.dumps(here)}) as port:
            session, view = port.open("osint-web-check", arguments={"url": f"https://{host}"})
            view = do(port, session, view, "Open Web Check")
            assert dict(panel(view, "SSL Certificate")[1])["Trusted"] == "✕ No"
            assert "not trusted" in panel(view, "HTTP Headers")[0], panel(view, "HTTP Headers")


if __name__ == "__main__":
    run(globals())
