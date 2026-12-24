"""Exercise the four workers with synthetic beta.24 JSONL and loopback providers."""
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import csv
import os
from pathlib import Path
from queue import Queue
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Thread
from urllib.parse import parse_qs, urlsplit
from uuid import UUID, uuid4

ROOT = Path(__file__).resolve().parents[1]
BINS = Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else ROOT / "target/debug"
PRODUCTION = "--production-smoke" in sys.argv
TARGET = "x86_64-pc-windows-msvc" if os.name == "nt" else "aarch64-apple-darwin"
PINS = json.loads((ROOT / "source-pins.json").read_text(encoding="utf-8"))


def manifest(slug):
    return json.loads((ROOT / slug / "extension.json").read_text(encoding="utf-8"))


class Process:
    def __init__(self, slug, data, origin, effects=None, **environment):
        self.slug = slug
        self.data = data
        self.data.mkdir(exist_ok=True)
        self.manifest = manifest(slug)
        self.effects = effects or {}
        self.calls = []
        self.frames = Queue()
        suffix = ".exe" if os.name == "nt" else ""
        self.executable = BINS / (slug + suffix)
        self.env = dict(os.environ, TEZBAR_SERVICE_LOOKUP_FIXTURE_ORIGIN=origin)
        self.env.update(environment)

    def __enter__(self):
        self.pipe = subprocess.Popen([str(self.executable)], stdin=subprocess.PIPE,
                                     stdout=subprocess.PIPE, env=self.env)

        def read():
            try:
                for line in self.pipe.stdout:
                    self.frames.put(json.loads(line))
            except Exception as error:
                self.frames.put(error)
            finally:
                self.frames.put(EOFError(self.slug))

        Thread(target=read, daemon=True).start()
        try:
            hello = self.frame()
            assert hello["type"] == "hello" and hello["protocol"] == 1, hello
            assert hello["id"] == self.manifest["id"], hello
            assert hello["version"] == self.manifest["version"], hello
            info = json.loads(subprocess.check_output([str(self.executable), "--protocol-info"], timeout=10))
            assert info["commands"] == list(PINS["sources"][self.slug]["commands"]), info
            assert self.request("initialize", protocol=1, extensionId=hello["id"],
                                packageDir=str(ROOT / self.slug), dataDir=str(self.data),
                                tempDir=str(self.data), platform=TARGET, reason="command",
                                grantedCapabilities=self.manifest["capabilities"])["ready"]
            return self
        except BaseException:
            self.__exit__(*sys.exc_info())
            raise

    def __exit__(self, exc_type, *_):
        try:
            if exc_type is None:
                self.request("shutdown")
                assert self.pipe.wait(timeout=10) == 0
        finally:
            if self.pipe.poll() is None:
                self.pipe.kill()
                self.pipe.wait(timeout=5)
            self.pipe.stdin.close()
            self.pipe.stdout.close()

    def frame(self):
        value = self.frames.get(timeout=25)
        if isinstance(value, Exception):
            raise value
        return value

    def send(self, value):
        self.pipe.stdin.write((json.dumps(value) + "\n").encode("utf-8"))
        self.pipe.stdin.flush()

    def request(self, method, *, error=None, **params):
        request_id = f"h:{uuid4()}"
        self.send(dict(type="request", id=request_id, method=method, params=params))
        while True:
            frame = self.frame()
            if frame["type"] == "request":
                host_method = frame["method"]
                assert host_method in self.effects, frame
                assert (host_method in self.manifest["capabilities"] or
                        host_method.removeprefix("host.") in self.manifest["capabilities"]), frame
                self.calls.append((host_method, frame["params"]))
                result = self.effects[host_method](frame["params"])
                self.send(dict(type="response", id=frame["id"], result=result))
            elif frame["type"] == "response":
                assert frame["id"] == request_id, frame
                if error:
                    assert error in frame["error"]["message"], frame
                    return None
                assert "error" not in frame, frame
                assert not any(secret in json.dumps(frame) for secret in SECRETS), "Credential in protocol output"
                return frame["result"]
            else:
                assert frame["type"] in ("event", "cancel"), frame

    def open(self, session, command, *, preferences=None, arguments=None, launch=None, error=None):
        return self.request("session.open", sessionId=session, commandName=command,
                            argumentValues=arguments or {}, preferences=preferences or {},
                            launchContext=launch or {}, error=error)

    def call(self, session, operation, *, error=None, **payload):
        return self.request("session.call", sessionId=session, operation="extension:" + operation,
                            payload=payload, error=error)

    def act(self, session, action_id, *, error=None, **values):
        return self.call(session, "invoke-action", actionId=action_id, formValues=values, error=error)

    def search(self, session, text):
        return self.call(session, "search-text-changed", searchText=text)

    def dispose(self, session):
        self.request("session.dispose", sessionId=session)



OMDB = "synthetic-omdb-key"
REDDIT = "synthetic-reddit-key"
VERCEL = "synthetic-vercel-key"
GATEWAY = "synthetic-gateway-key"
SECRETS = [OMDB, REDDIT, VERCEL, GATEWAY]
USER_AGENT = "windows:example.fixture:0.1 (by /u/test_fixture)"
ACCOUNT = {"accessToken": VERCEL, "teamId": "team_fixture"}
REDDIT_PREFS = {"redditToken": REDDIT, "redditUserAgent": USER_AGENT, "resultLimit": "73"}


@contextmanager
def server():
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def reply(self, value, code=200):
            raw = json.dumps(value).encode()
            self.send_response(code)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)

        def do_GET(self):
            path = urlsplit(self.path).path
            q = {k: values[0] for k, values in parse_qs(urlsplit(self.path).query).items()}
            self.server.calls.put((path, q))
            auth = self.headers.get("Authorization")
            if path == "/":
                assert auth is None
                assert q.pop("apikey") == OMDB
                key = q.get("i")
                if key:
                    return self.reply({"Response": "True", "imdbID": key, "Title": "Fixture Film",
                                       "Plot": "A completely synthetic plot.", "Genre": "Fiction"})
                if q["s"] == "empty":
                    return self.reply({"Response": "False", "Error": "Movie not found!"})
                if q["s"] == "bad-key":
                    return self.reply({"Response": "False", "Error": "Test rejected " + OMDB})
                items = [
                    {"imdbID": "tt01", "Title": "Fixture Film", "Type": "movie", "Year": "2026"},
                    {"imdbID": "tt02", "Title": "Fixture Series", "Type": "series", "Year": "2025"},
                    {"imdbID": "tt03", "Title": "Fixture OMDb Game", "Type": "game", "Year": "2024"},
                    {"imdbID": "nm44", "Title": "Fixture Person", "Type": "person"},
                ]
                return self.reply({"Response": "True", "Search": [entry for entry in items
                                    if not q.get("type") or q["type"] == entry["Type"]]})
            if path.startswith("/suggestion/titles/x/"):
                assert auth is None
                return self.reply({"d": [{"id": "tt04", "l": "Fixture Game", "qid": "videoGame", "y": 2021},
                                         {"id": "tt05", "l": "Fixture Non-Game", "qid": "movie"}]})
            if path in ("/search", "/r/example/search", "/subreddits/search"):
                assert auth == "Bearer " + REDDIT and self.headers.get("User-Agent") == USER_AGENT
                assert q["limit"] == "73"
                if q["q"] == "ratelimit":
                    return self.reply({}, 429)
                if path == "/subreddits/search":
                    item = {"display_name": "Example", "public_description": "Synthetic community"}
                else:
                    if path == "/r/example/search":
                        assert q["restrict_sr"] == "true"
                    item = {"permalink": "/r/example/comments/abcd/fixture/", "title": "Fixture post",
                            "subreddit": "example", "score": 24, "num_comments": 4, "selftext": "Fixture content"}
                return self.reply({"data": {"children": [{"data": item}]}})
            if path.startswith("/api/v2/"):
                assert auth is None
                status = {"status": {"description": "All Systems Operational"}}
                if path.endswith("summary.json"):
                    status["components"] = [{"id": "component1", "name": "Edge Fixtures", "status": "operational"}]
                    status["incidents"] = [{"id": "fake-incident", "name": "Fixture incident", "status": "identified",
                                            "incident_updates": [{"body": "Synthetic update", "created_at": "2026-01-01"}]}]
                    status["scheduled_maintenances"] = [{"id": "fake-maintenance", "name": "Fixture maintenance"}]
                else:
                    status["incidents"] = [{"id": "fake-incident", "name": "Duplicate incident"},
                                           {"id": "archived", "name": "Fixture historical incident"}]
                return self.reply(status)
            if path == "/v1/models":
                assert auth is None
                return self.reply({"data": [{"id": "fixture/text-model", "name": "Fixture Model",
                                            "description": "Synthetic model", "pricing": {"input": "0.01", "output": "0.02"}}]})
            if path == "/api/ai/leaderboard-export":
                assert auth is None and q["dataset"] in ("models", "labs", "providers")
                if q["dataset"] == "providers":
                    return self.reply({"rows": [{"name": "Fixture Provider", "rank": 1, "ranked_by": "Token Volume"}]})
                return self.reply({"rows": [
                    {"name": "Old fixture", "date": "2026-01-01", "share_percent": 60.1},
                    {"name": "Fixture " + q["dataset"], "date": "2026-02-01", "share_percent": 40.2},
                ]})
            assert auth == "Bearer " + VERCEL
            if path == "/api/ai/gateway-inference-requests":
                assert q["ownerId"] == "team_fixture" and q["startTime"] < q["endTime"]
                return self.reply({"data": [{"aiGatewayModelId": "fixture/text-model", "httpStatus": 200,
                                            "aiProvider": "synthetic", "timestamp": "2026-01-01"}]})
            if path == "/v2/teams/team_fixture":
                return self.reply({"slug": "fixture-team"})
            assert q["teamId"] == "team_fixture"
            if path == "/v8/projects":
                return self.reply({"projects": [{"id": "prj_1", "name": "fixture-project", "framework": "nextjs"}]})
            if path == "/v6/deployments":
                return self.reply({"deployments": [{"uid": "dpl_fixture", "name": "fixture-project",
                                                   "url": "fixture-project.example.test", "state": "READY"}]})
            if path == "/v5/domains":
                return self.reply({"domains": [{"name": "fixture.example", "registrar": "Vercel"}]})
            if path.startswith("/v1/registrar/domains/"):
                if "redirect" in path:
                    self.send_response(307)
                    self.send_header("Location", self.server.url + "/redirect-destination")
                    self.end_headers()
                    return
                if "failure" in path:
                    return self.reply({"available": False}, 503)
                return self.reply({"available": "unavailable" not in path})
            raise AssertionError(path)

        def do_POST(self):
            assert self.path == "/v1/chat/completions"
            assert self.headers.get("Authorization") == "Bearer " + GATEWAY
            data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            assert data["model"] == "fixture/text-model"
            assert data["messages"] == [{"role": "user", "content": "A synthetic prompt"}]
            self.server.calls.put(("POST", data))
            self.reply({"choices": [{"message": {"content": "This is a fixture answer."}}]})

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as http:
        http.calls = Queue()
        http.url = f"http://127.0.0.1:{http.server_port}"
        worker = Thread(target=http.serve_forever, daemon=True)
        worker.start()
        try:
            yield http
        finally:
            http.shutdown()
            worker.join()


def row_titles(view):
    return [child["props"]["title"] for child in view["root"]["children"] if child["type"] == "List.Item"]


def action(view, title, row=None):
    return next(action["id"] for action in view["actions"]
                if action["title"] == title and (row is None or action["id"] in row["props"]["actionIds"]))


def assert_inventory(slug):
    source = PINS["sources"][slug]
    definition = manifest(slug)
    assert definition["replaces"] == ["raycast." + slug]
    with (ROOT.parent.parent / "rust-ports-wave1/queue.csv").open(encoding="utf-8-sig") as queue:
        pinned = next(item for item in csv.DictReader(queue) if item["storeId"] == source["storeId"])
    assert [source["storeUrl"], source["sourceCommit"]] == [pinned["storeUrl"], pinned["sourceCommit"]]
    assert all(command["platforms"] == ["macOS", "Windows"] for command in definition["commands"])
    assert {item["name"]: item["mode"] for item in definition["commands"]} == source["commands"]
    assert definition["runtime"] == "rust" and definition["execution"] == "process"


def run_imdb(p):
    prefs = {"token": OMDB}
    view = p.open("combined", "combined", preferences=prefs)
    assert row_titles(view) == []
    view = p.search("combined", "a & b")
    assert row_titles(view) == ["Fixture Film", "Fixture Series"]
    detail = p.act("combined", action(view, "Show Details"))
    assert "synthetic plot" in detail["root"]["props"]["markdown"]
    p.act("combined", action(detail, "Copy URL"))
    assert p.calls[-1] == ("host.clipboard.write", {"text": "https://www.imdb.com/title/tt01/"})
    back = p.act("combined", detail["root"]["props"]["backActionId"])
    assert row_titles(back) == row_titles(view)
    p.act("combined", action(view, "Show Details"), error="no longer available")
    assert row_titles(p.search("combined", "empty")) == []
    p.call("combined", "search-text-changed", searchText="bad-key", error="OMDb rejected")
    augmented = p.open("with-games", "combined", preferences=dict(prefs, includeGames=True), arguments={"search": "Fixture"})
    assert row_titles(augmented) == ["Fixture Film", "Fixture Series", "Fixture OMDb Game", "Fixture Game"]
    for command, expected in [("movies", "Fixture Film"), ("series", "Fixture Series"), ("games", "Fixture Game")]:
        screen = p.open(command, command, arguments={"search": "Fixture"},
                        preferences=dict(prefs, openIn="browser") if command != "games" else {})
        assert row_titles(screen) == [expected], screen
        p.dispose(command)


def run_reddit(p):
    blank = p.open("no-auth", "index")
    assert "OAuth access token" in blank["root"]["children"][0]["props"]["title"]
    view = p.open("posts", "index", preferences=REDDIT_PREFS)
    view = p.search("posts", "hello world")
    assert row_titles(view) == ["Fixture post"]
    sort_id = view["root"]["props"]["searchBarAccessory"]["props"]["actionId"]
    view = p.act("posts", sort_id, value="new")
    assert view["root"]["props"]["searchBarAccessory"]["props"]["value"] == "new"
    detail = p.act("posts", action(view, "Show Post Details"))
    assert "Fixture content" in detail["root"]["props"]["markdown"]
    p.call("posts", "search-text-changed", searchText="ratelimit", error="HTTP 429")

    p.open("sub", "search-subreddits", preferences=REDDIT_PREFS)
    view = p.search("sub", "example")
    assert row_titles(view) == ["r/example"]
    view = p.act("sub", action(view, "Add Favorite"))
    assert action(view, "Remove Favorite")
    favorite = p.open("fav", "search-subreddits", preferences=REDDIT_PREFS)
    assert row_titles(favorite) == ["r/example"]
    scope = p.act("sub", action(view, "Search This Subreddit"))
    assert scope["root"]["props"]["searchBarPlaceholder"] == "Search this subreddit..."
    scoped = p.search("sub", "scope query")
    assert row_titles(scoped) == ["Fixture post"]
    view = p.act("sub", scoped["root"]["props"]["backActionId"])
    assert row_titles(view) == ["r/example"]
    p.act("fav", action(favorite, "Remove Favorite"))
    assert row_titles(p.open("emptyfav", "search-subreddits")) == []
    run_reddit_quick(p)


def run_reddit_quick(p):
    assert p.open("quick", "quick-search-subreddit",
                  arguments={"subreddit": "https://old.reddit.com/r/Example/", "query": "test & test"})["mode"] == "no-view"
    target = urlsplit(p.calls[-1][1]["target"])
    assert target.netloc == "www.reddit.com" and target.path == "/r/example/search/"
    assert parse_qs(target.query)["q"] == ["test & test"]
    p.open("quick2", "quick-search-subreddit", arguments={"subreddit": "/r/example"})
    assert p.calls[-1][1]["target"] == "https://www.reddit.com/r/example/"
    p.open("quick3", "quick-search-subreddit", arguments={"subreddit": "https://example.test/r/alias"}, error="valid subreddit")


def run_mail(p):
    for service in ("maildrop.cc", "harakirimail.com"):
        view = p.open(service, "index", preferences={"mailservice": service})
        assert view["mode"] == "no-view"
        ((open_method, url), (copy_method, address)) = p.calls[-2:]
        assert open_method == "host.shell.open" and copy_method == "host.clipboard.write"
        name, host = address["text"].split("@")
        assert UUID(name).version == 4 and host == service
        assert urlsplit(url["target"]).netloc == service and name in url["target"]
        assert host in view["message"]
    p.open("invalid", "index", preferences={"mailservice": "example.test"}, error="Unknown temporary email provider")


def run_components(p):
    view = p.open("geist", "search-components")
    assert len(row_titles(view)) == 59
    view = p.search("geist", "Avatar")
    assert row_titles(view) == ["Avatar"]
    p.act("geist", action(view, "Open in Browser"))
    assert p.calls[-1][1]["target"] == "https://vercel.com/geist/avatar"


def run_vercel(p, http):
    run_components(p)
    for command, expected in [("search-projects", "fixture-project"), ("search-deployments", "fixture-project"),
                               ("search-domains", "fixture.example"), ("search-ai-gateway-logs", "fixture/text-model")]:
        view = p.open(command, command, preferences=ACCOUNT)
        assert row_titles(view) == [expected], view
        p.act(command, action(view, "Open in Browser"))
        assert p.calls[-1][1]["target"].startswith("https://vercel.com/fixture-team/"), p.calls[-1]
    p.open("missing-token", "search-projects", error="Vercel access token")

    view = p.open("menu", "menu-bar-deployments", preferences=dict(ACCOUNT, maxDeployments="3"))
    assert view["root"]["type"] == "MenuBarExtra"
    assert [entry["props"]["title"] for entry in view["root"]["children"]] == [
        "All Systems Operational", "fixture-project | READY"]
    refreshed = p.call("menu", "refresh-session")
    p.act("menu", refreshed["root"]["children"][-1]["props"]["actionId"])
    assert p.calls[-1][1]["target"] == "https://fixture-project.example.test/"

    for host, expected in [("unused.example", "Available"), ("unavailable.example", "Not Available")]:
        view = p.open(host, "check-domain-availability", preferences=ACCOUNT, arguments={"domain": host})
        assert view["root"]["children"][0]["props"]["title"] == expected
    for host, error in [("failure.example", "HTTP 503"), ("redirect.example", "HTTP 307"), ("https://bad", "valid domain")]:
        p.open(host, "check-domain-availability", preferences=ACCOUNT, arguments={"domain": host}, error=error)

    for target, url in [("vercel", "https://vercel.com/fixture-team/fixture-project/fixture"),
                        ("deployUrl", "https://fixture-project.example.test/")]:
        view = p.open(target, "open-latest-deployment", preferences=dict(ACCOUNT, openTarget=target))
        assert view["mode"] == "no-view"
        assert p.calls[-1][1]["target"] == url

    view = p.open("models", "search-ai-gateway-models")
    assert row_titles(view) == ["Fixture Model"]
    details = p.act("models", action(view, "Show Details"))
    assert "Synthetic model" in details["root"]["props"]["markdown"]
    view = p.open("leaderboard", "ai-gateway-leaderboard")
    assert row_titles(view) == ["Fixture models"]
    for dataset, expected in [("labs", "Fixture labs"), ("providers", "Fixture Provider")]:
        select = view["root"]["props"]["searchBarAccessory"]["props"]["actionId"]
        view = p.act("leaderboard", select, value=dataset)
        assert row_titles(view) == [expected]

    view = p.open("play", "ai-gateway-playground", preferences={"aiGatewayApiKey": GATEWAY})
    assert view["root"]["type"] == "Form"
    assert not any(path == "POST" for path, _ in list(http.calls.queue))
    submit = next(entry["id"] for entry in view["actions"] if entry["kind"] == "submit-form")
    assert submit == view["root"]["props"]["submitActionId"]
    p.act("play", submit, model="bad model", prompt="A synthetic prompt", error="provider/model")
    answer = p.act("play", submit, model="fixture/text-model", prompt="A synthetic prompt")
    assert "fixture answer" in answer["root"]["props"]["markdown"]
    p.act("play", action(answer, "Copy Response"))
    assert p.calls[-1][1]["text"] == "This is a fixture answer."
    edit = p.act("play", answer["root"]["props"]["backActionId"])
    assert edit["root"]["children"][1]["props"]["defaultValue"] == "A synthetic prompt"

    view = p.open("status", "service-status")
    assert row_titles(view) == ["All Systems Operational", "Edge Fixtures", "Fixture incident",
                                "Fixture maintenance", "Fixture historical incident"]
    incident = view["root"]["children"][2]
    details = p.act("status", action(view, "Show Details", incident))
    assert "Synthetic update" in details["root"]["props"]["markdown"]


def run_all(data, http):
    effects = {"host.shell.open": lambda _: {"ok": True}, "host.clipboard.write": lambda _: {"ok": True}}
    for slug, run in [
        ("imdb", run_imdb),
        ("reddit-search", run_reddit),
        ("temporary-email", run_mail),
        ("vercast", lambda p: run_vercel(p, http)),
    ]:
        assert_inventory(slug)
        with Process(slug, data / slug, http.url, effects) as process:
            if not PRODUCTION:
                run(process)
            elif slug == "imdb":
                assert process.open("start", "combined")["root"]["type"] == "List"
            elif slug == "reddit-search":
                run_reddit_quick(process)
            elif slug == "temporary-email":
                run_mail(process)
            else:
                run_components(process)
    if PRODUCTION:
        assert http.calls.empty(), "Production smoke makes no provider requests"
    else:
        calls = list(http.calls.queue)
        assert not any(path == "/redirect-destination" for path, _ in calls)
        assert any(path == "/" and q.get("s") == "a & b" for path, q in calls)
        assert any(path == "/search" and q.get("sort") == "new" for path, q in calls)
        assert any(path == "/v6/deployments" and q.get("limit") == "3" for path, q in calls)
        assert sum(path == "POST" for path, _ in calls) == 1
        with Process("imdb", data / "reject-fixture", "https://example.test", effects) as process:
            process.open("reject", "movies", arguments={"search": "fixture"}, preferences={"token": OMDB},
                         error="Fixture origin must use numeric loopback HTTP")
    print(f"Passed beta.24 {'production smoke' if PRODUCTION else 'all 20 commands against localhost fixtures'}")


if __name__ == "__main__":
    with TemporaryDirectory() as temp, server() as http:
        run_all(Path(temp), http)
