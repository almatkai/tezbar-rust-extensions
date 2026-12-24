"""Exercise the shipping executables over the SDK JSONL protocol with disposable state."""

import argparse
import csv
import json
import os
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from queue import Queue
import subprocess
from tempfile import TemporaryDirectory
from threading import Thread
from urllib.parse import parse_qs, urlsplit
from uuid import uuid4

ROOT = Path(__file__).resolve().parents[1]
TARGET = "x86_64-pc-windows-msvc" if os.name == "nt" else "aarch64-apple-darwin"
SUFFIX = ".exe" if os.name == "nt" else ""


def load(path):
    return json.loads(path.read_text(encoding="utf-8"))


class Process:
    def __init__(self, bins, slug, data, origin=None):
        self.manifest = load(ROOT / slug / "extension.json")
        self.slug = slug
        self.data = data
        self.origin = origin
        self.binary = bins / (slug + SUFFIX)
        self.frames = Queue()
        self.host_calls = []

    def __enter__(self):
        self.data.mkdir(parents=True, exist_ok=True)
        environment = {key: os.environ[key] for key in ("PATH", "SystemRoot", "WINDIR") if key in os.environ}
        environment.update({key: str(self.data) for key in ("USERPROFILE", "APPDATA", "LOCALAPPDATA", "TEMP", "TMP")})
        if self.origin:
            environment["TEZBAR_DEVELOPER_DOCS_FIXTURE_ORIGIN"] = self.origin
        self.proc = subprocess.Popen([str(self.binary)], stdin=subprocess.PIPE, stdout=subprocess.PIPE, env=environment)

        def receive():
            try:
                for line in self.proc.stdout:
                    self.frames.put(json.loads(line))
            except Exception as error:
                self.frames.put(error)
            finally:
                self.frames.put(EOFError(self.slug))

        Thread(target=receive, daemon=True).start()
        try:
            hello = self.frame()
            assert (hello["type"], hello["id"], hello["version"], hello["protocol"]) == (
                "hello", self.manifest["id"], self.manifest["version"], 1
            ), hello
            assert self.request(
                "initialize", protocol=1, extensionId=hello["id"], platform=TARGET,
                packageDir=str(ROOT / self.slug), dataDir=str(self.data), tempDir=str(self.data),
                reason="command", grantedCapabilities=self.manifest["capabilities"]
            )["ready"]
        except BaseException:
            self.close()
            raise
        return self

    def close(self):
        if self.proc.poll() is None:
            self.proc.kill()
        self.proc.wait(timeout=5)
        self.proc.stdin.close()
        self.proc.stdout.close()

    def __exit__(self, exc_type, *_):
        try:
            if exc_type is None:
                self.request("shutdown")
                assert self.proc.wait(timeout=5) == 0
        finally:
            self.close()

    def frame(self):
        frame = self.frames.get(timeout=35)
        if isinstance(frame, Exception):
            raise frame
        return frame

    def send(self, frame):
        self.proc.stdin.write((json.dumps(frame) + "\n").encode("utf-8"))
        self.proc.stdin.flush()

    def request(self, method, error=None, **params):
        request_id = f"h:{uuid4()}"
        self.send(dict(type="request", id=request_id, method=method, params=params))
        while True:
            frame = self.frame()
            if frame["type"] == "request":
                name = frame["method"]
                assert name in self.manifest["capabilities"] or name.removeprefix("host.") in self.manifest["capabilities"], frame
                assert name in {"host.shell.open", "host.shell.openWithApp", "host.clipboard.write", "host.quicklinks.create"}, frame
                self.host_calls.append((name, frame["params"]))
                self.send(dict(type="response", id=frame["id"], result={
                    "status": "created", "ok": True
                }))
            elif frame["type"] == "response":
                assert frame["id"] == request_id, frame
                if error:
                    assert error in frame["error"]["message"], frame
                    return None
                assert "error" not in frame, frame
                payload = frame["result"]
                assert len(json.dumps(payload).encode()) < 900_000, "rendered payload exceeded fixture budget"
                return payload
            else:
                assert frame["type"] in {"event", "cancel"}, frame

    def open(self, command, session="main", error=None, **inputs):
        return self.request("session.open", sessionId=session, commandName=command, error=error, **inputs)

    def call(self, operation, session="main", error=None, **payload):
        return self.request("session.call", sessionId=session, operation="extension:" + operation, payload=payload, error=error)

    def act(self, action_id, session="main", error=None, **values):
        return self.call("invoke-action", session, error=error, actionId=action_id, formValues=values)

    def search(self, text, session="main"):
        return self.call("search-text-changed", session, searchText=text)


def rows(node):
    if isinstance(node, dict) and "root" in node:
        node = node["root"]
    result = [node["props"]] if node["type"] == "List.Item" else []
    for item in node.get("children", []):
        result.extend(rows(item))
    return result


def titles(view):
    return [row["title"] for row in rows(view)]


def action(view, title, row=None):
    ids = None if row is None else next(item["actionIds"] for item in rows(view) if item["title"] == row)
    return next(item["id"] for item in view["actions"] if item["title"] == title and (ids is None or item["id"] in ids))


def dropdown(view):
    return view["root"]["props"]["searchBarAccessory"]


def searchable(view, text=""):
    assert view["root"]["type"] == "List"
    assert view["root"]["props"]["__hasServerSearch"] is True
    assert view["root"]["props"]["filtering"] is False
    assert view["root"]["props"]["searchText"] == text


def verify_identities(bins):
    pins = load(ROOT / "source-pins.json")
    queue_path = ROOT.parents[1] / "rust-ports-wave1/queue.csv"
    with queue_path.open(encoding="utf-8-sig", newline="") as stream:
        entries = {int(row["position"]): row for row in csv.DictReader(stream)}
    for slug, pin in pins["extensions"].items():
        queue = entries[pin["position"]]
        for key in ("storeId", "storeUrl", "sourceCommit"):
            assert pin[key] == queue[key], (slug, key)
        manifest = load(ROOT / slug / "extension.json")
        assert manifest["schemaVersion"] == 3 and manifest["protocolVersion"] == 1
        assert manifest["id"] == pin["nativeId"]
        assert manifest["repository"] == pin["repository"]
        assert manifest["runtime"] == "rust" and manifest["execution"] == "process"
        assert manifest["replaces"] == [f"raycast.{slug}", pin["storeId"]]
        assert {cmd["name"]: cmd["mode"] for cmd in manifest["commands"]} == pin["commands"]
        assert all(cmd["launcher"]["id"] == f"extcmd:raycast.{slug}:{cmd['name']}" for cmd in manifest["commands"])
        assert (ROOT / slug / manifest["icon"]).is_file()
        assert (ROOT / slug / "licenses/RAYCAST-LICENSE").is_file()
        binary = bins / (slug + SUFFIX)
        info = json.loads(subprocess.check_output([str(binary), "--protocol-info"], timeout=10))
        assert (info["id"], info["version"], info["protocol"], set(info["commands"])) == (
            pin["nativeId"], manifest["version"], 1, set(pin["commands"])
        )
        subprocess.run([str(binary), "--self-test"], check=True, timeout=10, capture_output=True)


def test_laravel(bins, data):
    with Process(bins, "laravel-docs", data) as port:
        original = port.open("index")
        searchable(original)
        versions = dropdown(original)
        assert versions["props"]["value"] == "master"
        assert len(versions["children"]) == 19
        assert original["root"]["children"][0]["props"]["title"] == "Prologue"
        selected = port.act(versions["props"]["actionId"], value="13.x")
        assert dropdown(selected)["props"]["value"] == "13.x"
        results = port.search("routing")
        searchable(results, "routing")
        assert titles(results)[0] == "Routing"
        assert len(rows(results)) <= 11
        copy_id = action(results, "Copy URL", "Routing")
        port.act(copy_id)
        assert port.host_calls[-1] == ("host.clipboard.write", {"text": "https://laravel.com/docs/13.x/routing"})
        port.act(action(results, "Open in Browser", "Routing"))
        assert port.host_calls[-1] == ("host.shell.open", {"target": "https://laravel.com/docs/13.x/routing"})
        old = port.act(dropdown(results)["props"]["actionId"], value="4.2")
        port.act(copy_id, error="no longer available")
        port.act(action(old, "Copy URL", "Routing"))
        assert port.host_calls[-1][1]["text"] == "https://laravel.com/docs/4.2/routing"
        assert port.search("no matching page xyz")["root"]["children"][0]["type"] == "List.EmptyView"
        assert port.search("")["root"]["children"][0]["type"] == "List.Section"
    with Process(bins, "laravel-docs", data) as port:
        assert dropdown(port.open("index"))["props"]["value"] == "4.2"


def stack_question(number, title, answers, count, host="stackoverflow.com"):
    return {
        "question_id": number, "title": title, "answer_count": answers, "view_count": count,
        "link": f"https://{host}/questions/{number}/question-title", "tags": ["python", "matplotlib"],
    }


@contextmanager
def fixture():
    traffic = []

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            url = urlsplit(self.path)
            params = parse_qs(url.query, keep_blank_values=True)
            traffic.append((url.path, params))
            path = url.path
            if path == "/docs/docs.json":
                response = [
                    {"slug": "javascript", "name": "JavaScript", "alias": "js",
                     "links": {"home": "https://developer.mozilla.org/", "code": "https://github.com/mdn/content"}},
                    {"slug": "python~3.14", "name": "Python", "version": "3.14", "alias": "py"},
                    {"slug": "bad/../stub", "name": "Invalid Slug"},
                ]
            elif path == "/javascript/index.json":
                response = {"entries": [
                    {"name": "Array.from", "type": "Array", "path": "global_objects/array/from#syntax"},
                    {"name": "Array.from", "type": "Array", "path": "global_objects/array/from#syntax"},
                    {"name": "Array.from", "type": "Array", "path": "another/from"},
                    {"name": "Object.create", "type": "Object", "path": "global_objects/object/create"},
                    {"name": "Unsafe", "type": "Other", "path": "%2e%2e/outside"},
                    *[{"name": f"Generated {i}", "type": "Test", "path": f"generated/{i}"} for i in range(70)],
                ]}
            elif path == "/python~3.14/index.json":
                response = {"entries": [{"name": "pathlib.Path", "type": "Files", "path": "library/pathlib#pathlib.Path"}]}
            elif path == "/oversized/index.json":
                self.send_response(200)
                self.send_header("Content-Length", str(9 * 1024 * 1024))
                self.end_headers()
                return
            elif path == "/2.3/sites":
                if params["page"] == ["1"]:
                    response = {"has_more": True, "items": [
                        {"name": "Stack Overflow", "api_site_parameter": "stackoverflow", "site_url": "https://stackoverflow.com"},
                        {"name": "Excluded meta", "api_site_parameter": "math.meta",
                         "site_url": "https://math.meta.stackexchange.com", "site_type": "meta_site"},
                        {"name": "Excluded foreign site", "api_site_parameter": "foreign", "site_url": "https://example.org"},
                    ]}
                else:
                    response = {"has_more": False, "items": [
                        {"name": "Mathematics", "api_site_parameter": "math", "site_url": "https://math.stackexchange.com"}
                    ]}
            elif path == "/2.3/search/advanced":
                query = params["q"][0]
                if query == "trigger-error":
                    self.send_error(503)
                    return
                if query == "backoff":
                    response = {"items": [], "backoff": 120}
                elif query == "none":
                    response = {"items": []}
                elif params["site"] == ["math"]:
                    response = {"items": [stack_question(35, "Math Answer", 1, 10, "math.stackexchange.com")]}
                else:
                    response = {"items": [
                        stack_question(12, "Fewer answers", 1, 900),
                        stack_question(45, "Rich &#39;plot&#39; &amp; graph", 3, 100),
                        stack_question(36, "Tie with fewer views", 3, 85),
                        stack_question(41, "Wrong website", 4, 900, "example.org"),
                    ]}
            elif path == "/2.3/questions/45":
                response = {"items": [{
                    **stack_question(45, "Rich plot", 3, 100), "body_markdown": "Question body &lt;img src=x&gt;\n\n![picture](https://example.org/cat.png)",
                    "owner": {"display_name": "User &amp; Team", "link": "https://stackoverflow.com/users/1/team"},
                    "content_license": "CC BY-SA 4.0", "score": 7, "last_activity_date": 1_700_000_000,
                }]}
            elif path == "/2.3/questions/45/answers":
                response = {"has_more": True, "items": [{
                    "question_id": 45, "answer_id": 71, "score": 42, "is_accepted": True,
                    "body_markdown": "An answer with `example()`.",
                    "owner": {"display_name": "Answerer"}, "content_license": "CC BY-SA 4.0",
                }]}
            else:
                self.send_error(404)
                return
            body = json.dumps(response).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    thread = Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield f"http://127.0.0.1:{server.server_port}", traffic
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=5)


def test_devdocs(bins, data, origin, traffic):
    manifest = load(ROOT / "devdocs/extension.json")
    entry = next(cmd for cmd in manifest["commands"] if cmd["name"] == "search-entries")
    assert entry["arguments"][0]["name"] == "slug" and entry["arguments"][0]["required"] is True
    assert manifest["preferences"][0]["name"] == "primaryOpenInAction"
    with Process(bins, "devdocs", data, origin) as port:
        initial = port.open("search-docsets")
        searchable(initial)
        assert [section["props"]["title"] for section in initial["root"]["children"]] == ["Preferred", "Available"]
        matched = port.search("js")
        assert titles(matched) == ["JavaScript"]
        port.act(action(matched, "Open Project Repository", "JavaScript"))
        assert port.host_calls[-1] == ("host.shell.open", {"target": "https://github.com/mdn/content"})
        port.act(action(matched, "Copy Documentation Slug", "JavaScript"))
        assert port.host_calls[-1][1]["text"] == "javascript"
        port.act(action(matched, "Save as Quick Link", "JavaScript"))
        assert port.host_calls[-1] == ("host.quicklinks.create", {"link": "https://devdocs.io/javascript/", "name": "DevDocs JavaScript"})
        entries = port.act(action(matched, "Search Entries", "JavaScript"))
        assert entries["root"]["props"]["__hasMore"]
        assert len(rows(entries)) == 61
        assert len(rows(port.call("load-more"))) == 74
        narrowed = port.search("array.from")
        assert titles(narrowed) == ["Array.from", "Array.from", "Back to Documentations"]
        assert rows(narrowed)[0]["id"] != rows(narrowed)[1]["id"]
        assert narrowed["root"]["props"]["selectedItemId"] == rows(narrowed)[0]["id"]
        port.act(rows(narrowed)[0]["actionIds"][0])
        assert port.host_calls[-1][1]["target"] == "https://devdocs.io/javascript/global_objects/array/from#syntax"
        assert narrowed["root"]["props"]["backActionId"] == action(narrowed, "Back to Documentations")
        backed = port.act(narrowed["root"]["props"]["backActionId"])
        searchable(backed, "js")
        assert titles(backed) == ["JavaScript"]
        assert sum(path == "/javascript/index.json" for path, _ in traffic) == 1
        direct = port.open("search-entries", "direct", argumentValues={"slug": "python~3.14"},
                           preferences={"primaryOpenInAction": "app"})
        assert titles(direct) == ["pathlib.Path"]
        assert rows(direct)[0]["actionIds"][0] == action(direct, "Open in DevDocs")
        response = port.act(action(direct, "Open in DevDocs"), "direct")
        if os.name == "nt":
            assert response["effects"][0]["title"] == "DevDocs App Unavailable"
        else:
            assert port.host_calls[-1] == ("host.shell.openWithApp", {
                "path": "https://devdocs.io/python~3.14/library/pathlib#pathlib.Path", "appPath": "DevDocs"
            })
        port.open("search-entries", "bad", argumentValues={"slug": "../javascript"}, error="valid DevDocs")
        oversized = port.open("search-entries", "big", argumentValues={"slug": "oversized"})
        assert "exceeds the size limit" in oversized["root"]["children"][0]["props"]["description"]
        form = port.open("import-docs", "import")
        assert form["root"]["children"][0]["type"] == "Form.FilePicker"
        assert form["actions"][0]["kind"] == "submit-form"
        export = data / "devdocs.json"
        export.write_text('{"docs":["javascript"]}', encoding="utf-8")
        rejected = port.act(action(form, "Import"), "import", file=[str(export)])
        assert rejected["effects"][0]["style"] == "failure"
        export.write_text('{"docs":"python~3.14/python~3.14"}', encoding="utf-8")
        saved = port.act(action(rejected, "Import"), "import", file=[str(export)])
        assert saved["effects"][0]["style"] == "success"
    with Process(bins, "devdocs", data, origin) as port:
        reopened = port.open("search-docsets")
        assert reopened["root"]["children"][0]["props"]["title"] == "Preferred"
        assert titles(reopened["root"]["children"][0]) == ["Python"]


def test_stackexchange(bins, data, origin, traffic):
    with Process(bins, "stackoverflow", data, origin) as port:
        initial = port.open("commandSearchStackOverflow")
        searchable(initial)
        assert [option["props"]["value"] for option in dropdown(initial)["children"]] == ["stackoverflow", "math"]
        assert [params["page"] for path, params in traffic if path == "/2.3/sites"] == [["1"], ["2"]]
        found = port.search("plot & graph .python .c++")
        assert traffic[-1] == ("/2.3/search/advanced", {
            "site": ["stackoverflow"], "page": ["1"], "pagesize": ["20"], "order": ["desc"],
            "sort": ["relevance"], "q": ["plot & graph"], "tagged": ["python;c++"],
        })
        title = "Rich 'plot' & graph"
        assert titles(found) == [title, "Tie with fewer views", "Fewer answers"]
        port.act(action(found, "Copy URL", title))
        assert port.host_calls[-1] == ("host.clipboard.write", {"text": "https://stackoverflow.com/questions/45/question-title"})
        detail = port.act(action(found, "Read Question", title))
        assert detail["root"]["type"] == "Detail"
        markdown = detail["root"]["props"]["markdown"]
        assert "Question body" in markdown and "[image omitted]" in markdown and "example.org" not in markdown
        assert "CC BY" in markdown and "Original post" in markdown
        assert detail["root"]["children"][0]["type"] == "Detail.Metadata"
        answers = port.act(action(detail, "Read Answers"))
        assert "Accepted answer" in answers["root"]["props"]["markdown"]
        assert "An answer with" in answers["root"]["props"]["markdown"]
        assert "see more answers" in answers["root"]["props"]["markdown"]
        assert answers["root"]["props"]["backActionId"] == action(answers, "Back to Question")
        question = port.act(answers["root"]["props"]["backActionId"])
        assert question["root"]["props"]["backActionId"] == action(question, "Back to Results")
        back = port.act(question["root"]["props"]["backActionId"])
        searchable(back, "plot & graph .python .c++")
        assert titles(back)[0] == title + " (visited)"
        math = port.act(dropdown(back)["props"]["actionId"], value="math")
        assert titles(math) == ["Math Answer"]
        assert traffic[-1][1]["site"] == ["math"]
        after_open = port.act(action(math, "Open in Browser", "Math Answer"))
        assert port.host_calls[-1][1]["target"] == "https://math.stackexchange.com/questions/35/question-title"
        assert titles(after_open) == ["Math Answer (visited)"]
        assert port.search("trigger-error")["root"]["children"][0]["props"]["title"] == "Search Failed"
        assert port.search("none")["root"]["children"][0]["props"]["title"] == "No Questions Found"
        port.search("backoff")
        traffic_count = len(traffic)
        paused = port.search("search during backoff")
        assert "requested a pause" in paused["root"]["children"][0]["props"]["description"]
        assert len(traffic) == traffic_count
    with Process(bins, "stackoverflow", data, origin) as port:
        count_before = len(traffic)
        initial = port.open("commandSearchStackOverflow")
        assert dropdown(initial)["props"]["value"] == "math"
        assert len(traffic) == count_before
        assert titles(port.search("math")) == ["Math Answer (visited)"]
    with Process(bins, "stackoverflow", data / "invalid-origin", "https://example.org:4000") as port:
        initial = port.open("commandSearchStackOverflow")
        assert "numeric loopback" in initial["effects"][0]["message"]
        assert len(dropdown(initial)["children"]) == 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bins", type=Path, nargs="?", default=ROOT.parents[1] / "rust-ports-wave4/search-reference/target/debug")
    bins = parser.parse_args().bins.resolve()
    verify_identities(bins)
    with TemporaryDirectory(prefix="tezbar-developer-docs-jsonl-") as directory:
        data = Path(directory)
        test_laravel(bins, data / "laravel")
        print("Laravel Docs JSONL passed")
        with fixture() as (origin, traffic):
            test_devdocs(bins, data / "devdocs", origin, traffic)
            print("DevDocs JSONL passed")
            test_stackexchange(bins, data / "stack", origin, traffic)
            print("Search Stack Exchange Sites JSONL passed")


if __name__ == "__main__":
    main()
