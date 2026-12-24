import argparse
import base64
from datetime import datetime, timedelta, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
from threading import Thread
from urllib.parse import parse_qs, unquote, urlsplit

from harness import Process, ROOT, TOKEN, shown

CALLS = []
NOW = datetime.now(timezone.utc)
START = NOW.isoformat(timespec="seconds")
FUTURE = (NOW + timedelta(days=1)).isoformat(timespec="seconds")
ENTRY = {"id": 22, "workspace_id": 7, "description": "Fixture running timer",
         "duration": -1, "start": START, "stop": None}
PAST = {**ENTRY, "id": 23, "description": "Fixture past timer", "duration": 120, "stop": START}
MEETING = {"id": 12345678901, "topic": "Fixture planning", "start_time": START, "duration": 30,
           "join_url": "https://zoom.us/j/12345678901"}


def basic(user, password):
    return "Basic " + base64.b64encode(f"{user}:{password}".encode()).decode()


class Fixture(BaseHTTPRequestHandler):
    running = ENTRY

    def log_message(self, *_args):
        pass

    def serve(self):
        url = urlsplit(self.path)
        params = parse_qs(url.query)
        raw = self.rfile.read(int(self.headers.get("Content-Length", "0")))
        body = (parse_qs(raw.decode()) if url.path == "/zoom/oauth/token" else json.loads(raw)) if raw else None
        auth = self.headers.get("Authorization")
        CALLS.append((self.command, url.path, params, body))
        if url.path.startswith("/toggl/") and auth == basic(TOKEN, "api_token"):
            return self.toggl(url.path.removeprefix("/toggl"), body)
        if url.path == "/notion/search" and auth == "Bearer " + TOKEN and self.headers.get("Notion-Version") == "2022-06-28":
            if body.get("query") == "redirect":
                return self.reply(302, {}, {"Location":"/credential-leak"})
            if body.get("query") == "denied":
                return self.reply(403, {"sensitive_error": TOKEN})
            two = body.get("start_cursor") == "opaque+/="
            return self.reply(200, {"results":[{"object":"page","url":"https://www.notion.so/fixture",
                "properties":{"My Title":{"type":"title","title":[{"plain_text":"Second Page" if two else "Fixture Page"}]}},
                "last_edited_time":START}, {"object":"page","url":"javascript:alert(1)"}],
                "has_more":not two,"next_cursor":"opaque+/=" if not two else None})
        if url.path.startswith("/confluence/") and auth == basic("fixture@example.invalid", TOKEN):
            if url.path.endswith("/user"):
                return self.reply(200, {"results":[{"user":{"displayName":"Fixture Person","accountId":"acc:1"}}]})
            second = params.get("cursor") == ["next+/="]
            results = [{"title":"Second Space Page" if second else "Fixture Space Page",
                "url":"/spaces/DEV/pages/8/Fixture","resultGlobalContainer":{"title":"Dev"}}]
            return self.reply(200, {"results":results,"_links":{} if second else {"next":"/wiki/rest/api/search?cursor=next%2B%2F%3D"}})
        if url.path == "/zoom/oauth/token" and auth == basic("client-fixture", TOKEN):
            if body == {"grant_type":["account_credentials"],"account_id":["account-fixture"]}:
                return self.reply(200, {"access_token":"zoom-synthetic-credential","expires_in":3600})
        if url.path.startswith("/zoom/v2/") and auth == "Bearer zoom-synthetic-credential":
            return self.zoom(url.path.removeprefix("/zoom/v2"),params,body)
        return self.reply(401, {"sensitive_error":TOKEN})

    def toggl(self, path, body):
        if self.command == "GET":
            if path == "/me/time_entries/current":
                return self.reply(200, Fixture.running)
            if path == "/me/time_entries":
                return self.reply(200, [PAST])
            if path == "/me":
                return self.reply(200, {"default_workspace_id":7})
            if path == "/me/workspaces":
                return self.reply(200, [{"id":7,"name":"Fixture Workspace","organization_id":1},
                                        {"id":9,"name":"Secondary Workspace","organization_id":1}])
            if path.rsplit("/",1)[-1] in {"tags","clients","projects"}:
                return self.reply(200, [{"id":9,"name":"Fixture " + path.rsplit("/",1)[-1]}])
        elif path.endswith("/stop") and self.command == "PATCH":
            Fixture.running = None
            return self.reply(200, {**ENTRY,"stop":START,"duration":120})
        elif self.command in {"POST","PUT","DELETE"} and path.startswith("/workspaces/"):
            if self.command == "POST" and path.endswith("/time_entries") and body["duration"] == -1:
                Fixture.running = {**ENTRY, **body}
            return self.reply(200, {"id":22})
        return self.reply(404, {})

    def zoom(self, path, params, body):
        if self.command == "GET" and unquote(path) == "/users/host@fixture.invalid/meetings":
            second = params.get("next_page_token") == ["zoom+/="]
            return self.reply(200, {"meetings":[{**MEETING,"topic":"Fixture second meeting" if second else MEETING["topic"]}],
                                    "next_page_token":"" if second else "zoom+/="})
        if self.command == "POST" and unquote(path) == "/users/host@fixture.invalid/meetings":
            return self.reply(201, {**MEETING,"start_url":"https://zoom.us/s/12345678901?zak=synthetic"})
        if path == "/meetings/12345678901":
            return self.reply(200, MEETING if self.command == "GET" else None)
        return self.reply(404, {})

    def reply(self, status, data, headers=None):
        encoded = json.dumps(data).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length",str(len(encoded)))
        for name,value in (headers or {}).items(): self.send_header(name,value)
        self.end_headers()
        self.wfile.write(encoded)

    do_GET = do_POST = do_PATCH = do_PUT = do_DELETE = serve


def last(path, method=None):
    return [call for call in CALLS if unquote(call[1]).endswith(unquote(path)) and (method is None or method == call[0])][-1]


def toggle(p):
    prefs = {"togglApiToken":TOKEN}
    views = {c["name"]:p.launch(c["name"],prefs) for c in p.manifest["commands"]}
    assert shown(views["index"],"Fixture running timer")
    assert shown(views["updateTimeEntry"],"Edit Time Entry")
    assert shown(views["manageWorkspaces"],"Fixture Workspace")
    p.action("manageWorkspaces",views["manageWorkspaces"],"Use This Workspace for New Entries")
    assert last("/stop")[0] == "PATCH"
    p.request("background.event",resourceId="menuBar",actionId="refresh")
    assert p.effects[-1][0] == "host.tray.set"
    view = views["createTimeEntry"]
    form = {"description":"Synthetic entry","start":START,"stop":"","workspace":"7",
            "project":"9","tags":"fixture, test","billable":"true"}
    assert shown(p.action("createTimeEntry",view,"Save Time Entry",form),"Time Entry Saved")
    created = last("/workspaces/7/time_entries","POST")[3]
    assert created["duration"] == -1 and created["project_id"] == 9 and created["tags"] == ["fixture","test"]
    count = len(CALLS)
    assert shown(p.action("createTimeEntry",view,"Save Time Entry",form),"no longer available")
    assert count == len(CALLS)
    p.close("updateTimeEntry")
    view = p.action("updateTimeEntry",p.launch("updateTimeEntry",prefs),"Edit Time Entry")
    p.action("updateTimeEntry",view,"Save Time Entry",{**form,"description":"Updated"})
    assert last("/time_entries/22","PUT")[3]["description"] == "Updated"
    for command,kind,entity in (("manageTags","tags","Tag"),("manageClients","clients","Client"),("manageProjects","projects","Project")):
        view = views[command]
        assert shown(view,"Fixture " + kind)
        assert shown(p.action(command,view,f"Rename {entity}"),f"Rename {entity}")
        p.close(command)
        view = p.launch(command,prefs)
        view = p.action(command,view,f"Create {entity}")
        view = p.action(command,view,"Save",{"name":"Synthetic"})
        assert last(f"/workspaces/7/{kind}","POST")[3]["name"] == "Synthetic"
        count = len(CALLS)
        p.action(command,view,f"Delete {entity}")
        assert all(call[0] == "GET" for call in CALLS[count:])
        p.approve = True
        p.action(command,view,f"Delete {entity}")
        assert last(f"/{kind}/9","DELETE")
        p.approve = False
    p.request("background.event",resourceId="menuBar",actionId="stop")
    assert Fixture.running is None
    p.request("background.event",resourceId="menuBar",actionId="hide")
    assert p.effects[-1][0] == "host.background.release"


def notion(p):
    command = "commandSearchNotion"
    p.launch(command,expected_error="Notion integration token")
    view = p.launch(command,{"notionToken":TOKEN})
    assert shown(view,"Fixture Page")
    view = p.search(command,"fixture + &")
    assert last("/notion/search")[3]["query"] == "fixture + &"
    p.action(command,view,"Copy URL")
    assert p.effects[-1] == ("host.clipboard.write", {"text":"https://www.notion.so/fixture"})
    view = p.action(command,view,"Next Page")
    assert shown(view,"Second Page") and last("/notion/search")[3]["start_cursor"] == "opaque+/="
    p.search(command,"redirect",expected_error="HTTP 302")
    p.search(command,"denied",expected_error="HTTP 403")
    assert not any(path == "/credential-leak" for _,path,*_ in CALLS)


def confluence(p):
    prefs = {"siteUrl":"https://fixture.atlassian.net", "secondSiteUrl":"https://secondary.atlassian.net",
             "atlassianEmail":"fixture@example.invalid","atlassianToken":TOKEN}
    views = {c["name"]:p.launch(c["name"],prefs) for c in p.manifest["commands"]}
    assert shown(views["go"],"Starred") and shown(views["popular"],"Open Popular")
    assert shown(views["recent"],"Fixture Space Page")
    assert "recentlyViewedContent(100)" in last("/confluence/search")[2]["cql"][0]
    view = p.search("search",'title "x"')
    assert r'\"x\"' in last("/confluence/search")[2]["cql"][0]
    p.action("search",view,"Open in Confluence")
    assert p.effects[-1][1]["target"] == "https://fixture.atlassian.net/wiki/spaces/DEV/pages/8/Fixture"
    view = p.action("search",view,"Next Page")
    assert shown(view,"Second Space Page") and last("/confluence/search")[2]["cursor"] == ["next+/="]
    assert shown(p.search("people","Fixture"),"Fixture Person")
    site_actions = [a["id"] for a in views["switch-site"]["actions"] if a["title"] == "Switch Site"]
    p.request("session.call",sessionId="switch-site",operation="extension:invoke-action",payload={"actionId":site_actions[1]})
    p.close("new-page")
    p.launch("new-page",prefs)
    assert p.effects[-1][1]["target"].startswith("https://secondary.atlassian.net/wiki/create-content/page?")
    for kind in ("blog","whiteboard"):
        assert any(f"/wiki/create-content/{kind}?" in data["target"] for method,data in p.effects if method == "host.shell.open")


def zoom(p):
    prefs = {"zoomAccountId":"account-fixture","zoomClientId":"client-fixture",
             "zoomClientSecret":TOKEN,"zoomUserId":"host@fixture.invalid"}
    views = {c["name"]:p.launch(c["name"],prefs,{"meetingId":"123 4567 8901"}) for c in p.manifest["commands"]}
    assert any(data["target"].startswith("https://zoom.us/s/") for name,data in p.effects if name == "host.shell.open")
    assert last("/users/host%40fixture.invalid/meetings","POST")[3] == {"type":1}
    form = {"topic":"Synthetic meeting","start":FUTURE,"duration":"30","agenda":"Fixture"}
    assert shown(p.action("schedule-meeting",views["schedule-meeting"],"Schedule Meeting",form),"Meeting Scheduled")
    assert last("/users/host%40fixture.invalid/meetings","POST")[3]["type"] == 2
    upcoming = views["upcoming-meetings"]
    assert shown(upcoming,"Fixture planning")
    upcoming = p.action("upcoming-meetings",upcoming,"Next Page")
    assert shown(upcoming,"Fixture second meeting")
    assert last("/users/host%40fixture.invalid/meetings","GET")[2]["next_page_token"] == ["zoom+/="]
    edit = p.action("upcoming-meetings",upcoming,"Edit Meeting")
    upcoming = p.action("upcoming-meetings",edit,"Save Changes",form)
    assert last("/meetings/12345678901","PATCH")[3]["topic"] == "Synthetic meeting"
    p.approve = True
    p.action("upcoming-meetings",upcoming,"Delete Meeting")
    assert last("/meetings/12345678901","DELETE")
    p.request("background.event",resourceId="this-week-meetings",actionId="refresh")
    assert any(item["title"] == "Fixture planning" for item in p.effects[-1][1]["items"])
    p.request("background.event",resourceId="this-week-meetings",actionId="hide")
    assert sum(path == "/zoom/oauth/token" for _,path,*_ in CALLS) == 1


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--bins",type=Path,required=True)
    parser.add_argument("--production-smoke",action="store_true")
    args = parser.parse_args()
    fixture = ThreadingHTTPServer(("127.0.0.1",0),Fixture)
    Thread(target=fixture.serve_forever,daemon=True).start()
    try:
        for slug,test in [("toggl-track",toggle),("search-notion",notion),("confluence",confluence),("zoom",zoom)]:
            binary = args.bins.resolve() / (slug + (".exe" if sys.platform == "win32" else ""))
            with TemporaryDirectory(dir=ROOT) as folder:
                origin = None if args.production_smoke else f"http://127.0.0.1:{fixture.server_port}"
                with Process(binary,slug,folder,origin) as proc:
                    if args.production_smoke:
                        if slug == "zoom":
                            proc.launch("join-meeting",args={"meetingId":"12345678901"})
                            assert proc.effects[-1][1]["target"] == "https://zoom.us/j/12345678901"
                            proc.launch("upcoming-meetings",expected_error="Zoom host user ID")
                        elif slug == "confluence":
                            assert shown(proc.launch("go",{"siteUrl":"https://fixture.atlassian.net"}),"Starred")
                        elif slug == "search-notion":
                            proc.launch("commandSearchNotion",expected_error="Notion integration token")
                        else:
                            proc.launch("index",expected_error="Toggl API token")
                    else:
                        test(proc)
            print(f"{slug} {'production smoke' if args.production_smoke else 'loopback JSONL'} passed")
    finally:
        fixture.shutdown()


if __name__ == "__main__":
    main()



