"""Run the real Rust workers against synthetic loopback provider data."""
import argparse
import base64
from collections import Counter
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
from queue import Queue
import subprocess
from tempfile import TemporaryDirectory
from threading import Thread
from urllib.parse import parse_qs, urlsplit
from uuid import uuid4

ROOT = Path(__file__).resolve().parents[1]
CLOUD = "10000000-2000-3000-4000-500000000000"
JIRA_SITE = "https://test-tezbar.atlassian.net"
GITLAB_SITE = "https://gitlab.example.test/gitlab"
EMAIL = "synthetic-user@example.test"
JIRA_TOKEN, GITLAB_TOKEN = (uuid4().hex for _ in range(2))
JIRA_AUTH = "Basic " + base64.b64encode(f"{EMAIL}:{JIRA_TOKEN}".encode()).decode()
SECRETS = (JIRA_TOKEN, GITLAB_TOKEN, JIRA_AUTH)
SHA = "a" * 40
PAST = "b" * 40
PROJECT = dict(id=14, name="Fixture Project", path="project", path_with_namespace="team/project",
               default_branch="main", web_url=GITLAB_SITE + "/team/project")
GROUP = dict(id=17, name="Fixture Group", full_path="team", web_url=GITLAB_SITE + "/team")
USER = dict(id=99, username="fixture-user", name="Fixture User", web_url=GITLAB_SITE + "/fixture-user")
ISSUE = dict(id=12, iid=3, project_id=14, state="opened", title="Fixture GitLab issue",
             description="Sample issue", web_url=PROJECT["web_url"] + "/-/issues/3")
MR = dict(id=13, iid=4, project_id=14, state="opened", title="Fixture GitLab MR", sha=SHA,
          web_url=PROJECT["web_url"] + "/-/merge_requests/4")
TODO = dict(id=18, target=ISSUE, target_url=ISSUE["web_url"], action_name="assigned", author=USER)
PIPELINE = dict(id=27, ref="main", status="failed", web_url=PROJECT["web_url"] + "/-/pipelines/27")
COMMIT = dict(id=SHA, short_id=SHA[:8], title="Fixture commit")
JIRA = dict(key="DEMO-3", fields=dict(summary="Fixture Jira issue", project=dict(id="14", key="DEMO"),
                                     description=dict(type="doc", content=[dict(type="text", text="Sample Jira issue")]),
                                     status=dict(name="Open"), assignee=dict(displayName="Fixture User"),
                                     watches=dict(isWatching=False), customfield_10020=[dict(state="active", name="Fixture Sprint")]))


def safe_check(ok, message):
    if not ok:
        raise AssertionError(message)


def check_no_secrets(value):
    frame = json.dumps(value)
    safe_check(all(secret not in frame for secret in SECRETS), "Credential leaked into a worker frame")


class Child:
    def __init__(self, slug, bins, data, fixture=None):
        self.slug = slug
        self.manifest = json.loads((ROOT / slug / "extension.json").read_bytes())
        self.frames = Queue()
        self.calls = []
        self.confirm = True
        self.clipboard = "DEMO-3"
        self.trays = {}
        self.data = data
        self.exe = bins / (slug + (".exe" if os.name == "nt" else ""))
        self.env = os.environ.copy()
        self.env.pop("TEZBAR_WORK_TRACKING_FIXTURE", None)
        if fixture:
            self.env["TEZBAR_WORK_TRACKING_FIXTURE"] = fixture

    def __enter__(self):
        self.data.mkdir(exist_ok=True)
        self.process = subprocess.Popen([self.exe], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                        stderr=subprocess.PIPE, env=self.env)
        Thread(target=self.read_frames, daemon=True).start()
        try:
            frame = self.frames.get(timeout=15)
            assert frame["type"] == "hello" and frame["protocol"] == 1
            assert frame["id"] == self.manifest["id"] and frame["version"] == self.manifest["version"]
            assert self.request("initialize", protocol=1, extensionId=frame["id"],
                                packageDir=str(ROOT / self.slug), dataDir=str(self.data), tempDir=str(self.data),
                                platform="x86_64-pc-windows-msvc" if os.name == "nt" else "aarch64-apple-darwin",
                                grantedCapabilities=self.manifest["capabilities"])["ready"]
        except BaseException:
            self.stop()
            raise
        return self

    def __exit__(self, kind, *_):
        try:
            if kind is None:
                self.request("shutdown")
                assert self.process.wait(timeout=10) == 0
                safe_check(self.process.stderr.read() == b"", "Worker wrote to stderr")
        finally:
            self.stop()

    def stop(self):
        if self.process.poll() is None:
            self.process.kill()
            self.process.wait(timeout=5)
        for pipe in (self.process.stdin, self.process.stdout, self.process.stderr):
            pipe.close()

    def read_frames(self):
        try:
            for line in self.process.stdout:
                try:
                    frame = json.loads(line)
                    check_no_secrets(frame)
                    self.frames.put(frame)
                except (AssertionError, ValueError):
                    self.frames.put({"type":"invalid"})
        finally:
            self.frames.put(None)

    def send(self, frame):
        self.process.stdin.write((json.dumps(frame) + "\n").encode())
        self.process.stdin.flush()

    def request(self, method, **params):
        ident = "h:" + str(uuid4())
        self.send(dict(type="request", id=ident, method=method, params=params))
        while True:
            frame = self.frames.get(timeout=60)
            safe_check(frame is not None and frame["type"] != "invalid", "Worker frame was missing or invalid")
            if frame["type"] == "request":
                name, args = frame["method"], frame["params"]
                assert name.removeprefix("host.") in self.manifest["capabilities"], name
                self.calls.append((name, args))
                result = True
                if name == "host.dialog.confirm":
                    assert args["buttons"] == ["Cancel", "Confirm"]
                    result = {"response": int(self.confirm)}
                elif name == "host.clipboard.read":
                    result = self.clipboard
                elif name == "host.tray.set":
                    self.trays[args["resourceId"]] = args
                elif name == "host.tray.remove":
                    self.trays.pop(args["resourceId"], None)
                elif name == "host.window.launchCommand":
                    modes = {c["name"]: c["mode"] for c in self.manifest["commands"]}
                    assert modes[args["commandName"]] == "view"
                    result = {"status":"accepted"}
                self.send(dict(type="response", id=frame["id"], result=result))
            elif frame["type"] == "response":
                safe_check(frame["id"] == ident and "error" not in frame, f"Worker rejected {method}")
                return frame["result"]

    def run(self, command, args=None, prefs=None, context=None):
        ident = uuid4().hex
        result = self.request("session.open", sessionId=ident, commandName=command,
                              argumentValues=args or {}, preferences=prefs or {}, launchContext=context)
        return ident, expect(result)

    def call(self, session, op, **payload):
        return expect(self.request("session.call", sessionId=session, operation="extension:" + op, payload=payload))

    def act(self, session, action_id, **fields):
        return self.call(session, "invoke-action", actionId=action_id, formValues=fields)

    def close(self, session):
        self.request("session.dispose", sessionId=session)

    def event(self, menu, action):
        self.request("background.event", resourceId=menu, actionId=action)


def expect(reply):
    check_no_secrets(reply)
    return reply


def action(view, label):
    found = next((a["id"] for a in view.get("actions", []) if a["title"] == label), None)
    safe_check(found is not None, f"Missing action {label}: {view.get('navigationTitle') or view.get('title')}")
    return found


def select(view):
    def find(node):
        if node["type"] == "List.Item":
            return node["props"]["actionIds"][0]
        for child in node.get("children", []):
            target = find(child)
            if target:
                return target
    return find(view["root"])


def root(view, kind):
    safe_check(view.get("root", {}).get("type") == kind, f"Expected {kind}, got {view.get('root', {}).get('type')}")
    return view["root"]


class Fixture:
    def __init__(self):
        self.jqls = []
        self.calls = Counter()
        self.bodies = {}
        self.failures = []
        self.redirects = 0
        self.gitlab_issue_state = "opened"

    @contextmanager
    def serving(self):
        fixture = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def respond(self):
                route = urlsplit(self.path)
                size = int(self.headers.get("Content-Length", 0))
                data = json.loads(self.rfile.read(size)) if size else None
                try:
                    status, response, extra = fixture.route(self.command, route.path, parse_qs(route.query), data, self.headers)
                except AssertionError:
                    fixture.failures.append("Unexpected provider route, query, or authentication")
                    status, response, extra = 500, {}, {}
                payload = json.dumps(response).encode() if response is not None else b""
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(payload)))
                for key, value in extra.items():
                    self.send_header(key, value)
                self.end_headers()
                self.wfile.write(payload)

            do_GET = do_POST = do_PUT = do_DELETE = respond

        with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
            thread = Thread(target=server.serve_forever, daemon=True)
            thread.start()
            try:
                yield f"http://127.0.0.1:{server.server_port}"
            finally:
                server.shutdown()
                thread.join()

    def route(self, method, path, query, data, headers):
        if path == "/_edge/tenant_info":
            assert not headers.get("Authorization") and not headers.get("PRIVATE-TOKEN")
            return 200, {"cloudId":CLOUD}, {}
        if path == "/never-follow":
            self.redirects += 1
            return 403, {}, {}
        if path.startswith(f"/ex/jira/{CLOUD}/rest/api/3/"):
            assert headers.get("Authorization") == JIRA_AUTH and not headers.get("PRIVATE-TOKEN")
            path = path.removeprefix(f"/ex/jira/{CLOUD}/rest/api/3/")
            provider = "jira"
            status, response, extra = self.jira(method, path, query, data)
        else:
            assert path.startswith("/gitlab/api/")
            path = path.removeprefix("/gitlab/api/")
            provider = "gitlab"
            if path == "v4/user" and headers.get("PRIVATE-TOKEN") == "synthetic-invalid-token":
                return 302, {}, {"Location":"/never-follow"}
            assert headers.get("PRIVATE-TOKEN") == GITLAB_TOKEN and not headers.get("Authorization")
            status, response, extra = self.gitlab(method, path, query, data)
            path = path.removeprefix("v4/")
        self.calls[provider, method, path] += 1
        if data is not None:
            self.bodies[provider, method, path] = data
        return status, response, extra

    def jira(self, method, path, query, data):
        if path == "myself":
            return 200, {"accountId":"synthetic-id"}, {}
        if path == "search/jql":
            assert method == "POST" and "summary" in data["fields"]
            self.jqls.append(data["jql"])
            extras = {} if data.get("nextPageToken") else {"nextPageToken":"next-fixture-page"}
            return 200, {"issues":[JIRA], **extras}, {}
        if path == "project/search":
            return 200, {"values":[{"key":"DEMO","name":"Fixture Jira Project"}], "isLast":True}, {}
        if path == "filter/my":
            assert query["includeFavourites"] == ["true"]
            return 200, [{"name":"My fixture filter","jql":"project = DEMO","favourite":True}], {}
        if path == "field":
            return 200, [{"id":"customfield_10020","schema":{"custom":"com.pyxis.greenhopper.jira:gh-sprint"}}], {}
        if path == "issue/createmeta/DEMO/issuetypes":
            return 200, {"issueTypes":[{"id":"10010","name":"Task"}]}, {}
        if path == "issue/createmeta/DEMO/issuetypes/10010":
            return 200, {"fields":[
                {"fieldId":"description","name":"Description","required":False},
                {"fieldId":"assignee","name":"Assignee","required":False},
                {"fieldId":"customfield_10041","name":"Effort","schema":{"type":"number"},"required":True},
            ]}, {}
        if path == "issue" and method == "POST":
            assert data["fields"]["summary"] == "Synthetic created issue"
            assert data["fields"]["description"]["type"] == "doc"
            assert data["fields"]["assignee"] == {"accountId":"synthetic-id"}
            assert data["fields"]["customfield_10041"] == 2
            return 201, {"key":"DEMO-9"}, {}
        if path in ("issue/DEMO-3", "issue/DEMO-9"):
            return 200, JIRA, {}
        if path == "issue/DEMO-3/transitions":
            if method == "POST":
                assert data == {"transition":{"id":"11"}}
                return 204, None, {}
            return 200, {"transitions":[{"id":"11","name":"In Progress"}]}, {}
        if path == "issue/DEMO-3/comment":
            if method == "POST":
                assert data["body"]["type"] == "doc"
                return 201, {}, {}
            return 200, {"comments":[{"author":{"displayName":"Fixture User"},
                                       "body":{"type":"text","text":"Fixture comment"}}]}, {}
        if path == "priority/search":
            return 200, {"values":[{"id":"2","name":"High"}]}, {}
        if path == "user/assignable/search":
            return 200, [{"accountId":"synthetic-id","displayName":"Fixture User"}], {}
        if path == "issue/DEMO-3/assignee":
            assert method == "PUT" and "accountId" in data
            return 204, None, {}
        if path == "issue/DEMO-3/watchers":
            return 204, None, {}
        raise AssertionError

    def gitlab(self, method, path, query, data):
        if path == "graphql":
            assert "workItems(types: [EPIC]" in data["query"]
            assert data["variables"]["path"] == "team"
            return 200, {"data":{"group":{"workItems":{
                "nodes":[{"iid":"1","title":"Fixture epic","state":"opened","webUrl":GROUP["web_url"] + "/-/work_items/1"}],
                "pageInfo":{"hasNextPage":False}
            }}}}, {}
        path = path.removeprefix("v4/")
        if path == "user":
            return 200, USER, {}
        if path == "user/status":
            return 200, {"message":"Fixture status","emoji":"coffee"}, {}
        if path == "users":
            return 200, [USER], {}
        if path in ("issues","projects/14/issues"):
            if method == "POST":
                assert data["title"] == "Fixture new issue"
                return 201, ISSUE, {}
            return 200, [dict(ISSUE, state=self.gitlab_issue_state)], {"X-Next-Page":"2"} if query.get("page")==["1"] else {}
        if path == "projects/14/issues/3":
            if method == "PUT":
                assert data["state_event"] in ("close","reopen")
                self.gitlab_issue_state = "closed" if data["state_event"] == "close" else "opened"
            return 200, dict(ISSUE, state=self.gitlab_issue_state), {}
        if path in ("merge_requests","projects/14/merge_requests"):
            if method == "POST":
                assert data["source_branch"] == "topic" and data["target_branch"] == "main"
                return 201, MR, {}
            return 200, [MR], {}
        if path == "projects/14/merge_requests/4":
            return 200, MR, {}
        if path == "projects/14/merge_requests/4/merge":
            assert data == {"sha":SHA}
            return 200, dict(MR, state="merged"), {}
        if path == "projects/14/issues/3/notes":
            return (201, {}, {}) if method == "POST" else (200,[{"body":"Test comment","author":USER}],{})
        if path == "projects":
            return 200, [PROJECT], {}
        if path in ("groups","groups/17"):
            return 200, [GROUP] if path == "groups" else GROUP, {}
        if path == "groups/17/epics":
            return 404, {}, {}
        if path == "todos":
            return 200, [TODO], {}
        if path in ("todos/18/mark_as_done","todos/mark_as_done"):
            return 204, None, {}
        if path == "projects/14":
            return 200, PROJECT, {}
        if path == "projects/14/repository/branches":
            return 200, [{"name":"main"},{"name":"topic"}], {}
        if path == "projects/14/pipelines":
            return 200, [PIPELINE], {}
        if path == "projects/14/pipelines/27":
            return 200, PIPELINE, {}
        if path == "projects/14/pipelines/27/jobs":
            return 200, [{"id":120,"name":"Fixture job","status":"failed","web_url":PROJECT["web_url"] + "/-/jobs/120"}], {}
        if path == "events":
            return 200, [{"action_name":"pushed to","project_id":14,"push_data":{"commit_to":SHA,"commit_from":PAST,"ref":"topic"}}], {}
        if path == "projects/14/repository/compare":
            assert query["from"] == [PAST] and query["to"] == [SHA]
            return 200, {"commits":[COMMIT]}, {}
        raise AssertionError


def configure(child, cmd, fields):
    session, view = child.run(cmd)
    form = child.act(session, action(view, "Configure Account"))
    assert form["actions"][0]["kind"] == "submit-form"
    token = next(n for n in root(form, "Form")["children"] if n["type"] == "Form.PasswordField")
    assert token["props"]["id"] == "token" and "defaultValue" not in token["props"]
    reply = child.act(session, action(form, "Verify and Save"), **fields)
    root(reply, "Detail")
    action(reply, "Continue to Command")
    if os.name == "nt":
        protected = (child.data / "work-tracking-account.dpapi").read_bytes()
        safe_check(bool(protected) and all(secret.encode() not in protected for secret in SECRETS),
                   "Windows credential storage did not protect the saved token")
    child.close(session)


def test_jira(child, fixture):
    configure(child, "search-issues", dict(site=JIRA_SITE, cloud=CLOUD, email=EMAIL, token=JIRA_TOKEN))
    for command, jql in [
        ("open-issues","assignee = currentUser()"),
        ("reported-issues","reporter = currentUser()"),
        ("watched-issues","watcher = currentUser()"),
        ("recently-updated-issues","updated >= -1w"),
    ]:
        session, view = child.run(command, prefs={"showActiveSprintIssues":True})
        root(view, "List")
        assert jql in fixture.jqls[-1]
        if command == "open-issues":
            assert root(view,"List")["children"][0]["props"]["title"].startswith("Active Sprint")
        child.close(session)
    session, view = child.run("active-sprints")
    root(child.act(session,select(view)),"List")
    assert "sprint in openSprints()" in fixture.jqls[-1]
    child.close(session)
    session, view = child.run("my-filters")
    root(child.act(session,select(view)),"List")
    assert fixture.jqls[-1] == "project = DEMO"
    child.close(session)
    session, view = child.run("search-issues")
    view = child.call(session,"search-text-changed",searchText="DEMO-3")
    assert 'issuekey = "DEMO-3"' in fixture.jqls[-1]
    view = child.act(session,action(view,"Next Page"))
    assert fixture.bodies["jira","POST","search/jql"]["nextPageToken"] == "next-fixture-page"
    view = child.act(session,select(view))
    child.act(session,action(view,"Copy Issue Key"))
    assert child.calls[-1] == ("host.clipboard.write",{"text":"DEMO-3"})
    form = child.act(session,action(view,"Change Status"))
    view = child.act(session,action(form,"Apply Change"),choice="11")
    assert fixture.calls["jira","POST","issue/DEMO-3/transitions"] == 1
    form = child.act(session,action(view,"Add Comment"))
    view = child.act(session,action(form,"Add Comment"),comment="Synthetic note")
    assert fixture.calls["jira","POST","issue/DEMO-3/comment"] == 1
    form = child.act(session,action(view,"Assign to User"))
    form = child.act(session,action(form,"Find Assignable Users"),user="Fixture")
    view = child.act(session,action(form,"Apply Change"),choice="synthetic-id")
    child.act(session,action(view,"Start Watching"))
    assert fixture.calls["jira","PUT","issue/DEMO-3/assignee"] == 1
    assert fixture.calls["jira","POST","issue/DEMO-3/watchers"] == 1
    child.close(session)
    session, view = child.run("create-issue",prefs={"copyURLtoClipboard":True})
    view = child.act(session,select(view))
    form = child.act(session,select(view))
    root(form,"Form")
    view = child.act(session,action(form,"Create Issue"),summary="Synthetic created issue",
                     description="Fixture description",assignee="synthetic-id",customfield_10041="2")
    action(view,"Show Created Issue")
    assert child.calls[-1] == ("host.clipboard.write",{"text":JIRA_SITE + "/browse/DEMO-9"})
    child.close(session)
    session, view = child.run("open-from-clipboard")
    action(view,"Copy Issue Key")
    child.close(session)


def test_gitlab(child, fixture):
    configure(child, "issue_my", dict(site=GITLAB_SITE, token=GITLAB_TOKEN))
    session, view = child.run("issue_my")
    view = child.act(session,action(view,"Next Page"))
    view = child.act(session,select(view))
    close = action(view,"Close")
    child.confirm = False
    child.act(session,close)
    assert fixture.calls["gitlab","PUT","projects/14/issues/3"] == 0
    child.confirm = True
    view = child.act(session,close)
    assert fixture.calls["gitlab","PUT","projects/14/issues/3"] == 1, (view.get("effects"), fixture.failures)
    child.act(session,close)
    assert fixture.calls["gitlab","PUT","projects/14/issues/3"] == 1
    view = child.act(session,action(view,"Reopen"))
    form = child.act(session,action(view,"Add Comment"))
    child.act(session,action(form,"Add Comment"),comment="Synthetic comment")
    child.close(session)
    for command in ("issue_search","mr_search","user_search","group_search","project_search","project_starred",
                    "group_my","event_my","commits_my","reviews"):
        session, view = child.run(command)
        root(view,"List")
        assert select(view), command
        child.close(session)
    for command in ("epics","epic_search"):
        session, view = child.run(command)
        view = child.act(session,select(view))
        root(view,"List")
        assert select(view)
        child.close(session)
    session, view = child.run("mr_my", args={"scope":"reviews_for_me"})
    view = child.act(session,select(view))
    child.act(session,action(view,"Merge"))
    assert fixture.calls["gitlab","PUT","projects/14/merge_requests/4/merge"] == 1
    child.close(session)
    for command, title in (("issue_create","Create Issue"),("mr_create","Create Merge Request")):
        session, view = child.run(command)
        form = child.act(session,select(view))
        result = child.act(session,action(form,title),title="Fixture new issue",source="topic",target="main")
        root(result,"Detail")
        child.close(session)
    session, view = child.run("todos")
    view = child.act(session,select(view))
    child.act(session,action(view,"Mark as Done"))
    assert fixture.calls["gitlab","POST","todos/18/mark_as_done"] == 1
    child.close(session)
    session, view = child.run("project_view",args={"projectId":"14"})
    view = child.act(session,action(view,"Show Branches"))
    assert select(view)
    child.close(session)
    session, view = child.run("pipeline_my")
    view = child.act(session,select(view))
    assert select(child.act(session,action(view,"Show Jobs")))
    child.close(session)
    session, view = child.run("status")
    assert view["actions"][0]["title"] == "Save Status"
    view = child.act(session,action(view,"Save Status"),message="Fixture status",emoji="coffee",expires="30_minutes")
    assert fixture.bodies["gitlab","PUT","user/status"]["clear_status_after"] == "30_minutes"
    child.close(session)

    for command in ("todomenubar","mrmenu","issuemenu"):
        session, _ = child.run(command)
        menu = child.trays[command]
        row = next(item["id"] for item in menu["items"] if item["id"].startswith("row-"))
        child.event(command,row)
        assert child.calls[-1][0] == "host.shell.open"
        child.event(command,"configure")
        assert child.calls[-1][1]["launchContext"] == {"configure":True}
        child.event(command,"refresh")
        child.event(command,row)
        assert child.calls[-1][0] == "host.tray.set", "An old menu item must not open a link"
        child.event(command,"stop")
        assert command not in child.trays
        child.close(session)
    child.request("background.activate",key="issuemenu",data={"showtext":False})
    assert "issuemenu" in child.trays

    # A failed reconfiguration preserves the previous grant. Redirects must never be followed.
    session, form = child.run("issue_my",context={"configure":True})
    reply = child.act(session,action(form,"Verify and Save"),site=GITLAB_SITE,token="synthetic-invalid-token")
    assert reply["effects"][0]["style"] == "failure"
    assert fixture.redirects == 0
    child.close(session)


def assert_pins():
    pins = json.loads((ROOT / "source-pins.json").read_bytes())
    for slug, source in pins["sources"].items():
        manifest = json.loads((ROOT / slug / "extension.json").read_bytes())
        assert source["nativeId"] == manifest["id"]
        assert {entry["name"]:entry["mode"] for entry in manifest["commands"]} == source["commands"]
        assert not manifest["artifacts"]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--bins", type=Path, required=True)
    parser.add_argument("--production-smoke", action="store_true")
    opts = parser.parse_args()
    bins = opts.bins.resolve()
    assert_pins()
    with TemporaryDirectory() as tmp:
        base = Path(tmp)
        jira_data, gitlab_data = base / "jira", base / "gitlab"
        if opts.production_smoke:
            with Child("jira",bins,jira_data) as child:
                child.run("open-from-clipboard",prefs={"baseUrl":"https://jira.example.test"})
                assert child.calls[-1] == ("host.shell.open",{"target":"https://jira.example.test/browse/DEMO-3"})
                _, view = child.run("search-issues")
                action(view,"Configure Account")
            with Child("gitlab",bins,gitlab_data) as child:
                _, view = child.run("issue_my")
                action(view,"Configure Account")
            print("Production smoke passed with mocked desktop effects and no provider requests.")
            return
        fixture = Fixture()
        with fixture.serving() as url:
            with Child("jira",bins,jira_data,url) as child:
                test_jira(child,fixture)
            with Child("gitlab",bins,gitlab_data,url) as child:
                test_gitlab(child,fixture)
            for slug, command, data in [("jira","search-issues",jira_data),("gitlab","issue_my",gitlab_data)]:
                with Child(slug,bins,data,url) as child:
                    session, view = child.run(command)
                    root(view,"List")
                    form = child.act(session,action(view,"Configure Account"))
                    root(child.act(session,action(form,"Forget Saved Token")),"Detail")
                    _, view = child.run(command)
                    action(view,"Configure Account")
                if os.name == "nt":
                    protected = (data / "work-tracking-account.dpapi").read_bytes()
                    assert all(secret.encode() not in protected for secret in SECRETS)
        safe_check(not fixture.failures, "Fixture received an unexpected provider call")
    print("Loopback protocol passed for all 32 pinned Jira and GitLab commands.")


if __name__ == "__main__":
    main()

