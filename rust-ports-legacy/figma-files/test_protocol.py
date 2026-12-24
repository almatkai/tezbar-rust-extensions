"""Check the Figma folder flow without a real account or clipboard."""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
from queue import Queue
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Thread
from urllib.parse import parse_qs, urlsplit
from uuid import uuid4


FIGMA = "https://www.figma.com/"
TOKEN = "fixture-figma-key"


class Provider(BaseHTTPRequestHandler):
    calls = []

    def log_message(self, *_):
        pass

    def do_GET(self):
        url = urlsplit(self.path)
        self.calls.append((url.path,parse_qs(url.query)))
        assert self.headers["X-Figma-Token"] == TOKEN
        data = {
            "/v2/teams/123/folders": {"name":"Fixture Team","folders":[{"id":"1","name":"Group"}]},
            "/v2/folders/1/files": {"files":[{"key":"demo123","name":"Fixture Design","editor_type":"figma",
                "branches":[{"key":"branch123","name":"Review"}]}]},
            "/v2/folders/1/folders": {"folders":[{"id":"2","name":"Nested Folder"}]},
            "/v2/folders/2/folders": {"folders":[]},
            "/v2/folders/2/files": {"files":[{"key":"board123","name":"Fixture Board","editor_type":"figjam"}]},
        }.get(url.path)
        if data is None:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(json.dumps(data).encode())


def run(binary,folder,origin=None):
    env = dict(os.environ)
    env.pop("TEZBAR_FIGMA_FIXTURE",None)
    if origin:
        env["TEZBAR_FIGMA_FIXTURE"] = origin
    platform = "aarch64-apple-darwin" if sys.platform == "darwin" else "x86_64-pc-windows-msvc"
    handle = subprocess.Popen([binary],stdin=subprocess.PIPE,stdout=subprocess.PIPE,env=env)
    frames = Queue()

    def collect():
        for line in handle.stdout:
            frames.put(json.loads(line))

    def read():
        return frames.get(timeout=30)

    def send(frame):
        handle.stdin.write((json.dumps(frame)+"\n").encode())
        handle.stdin.flush()

    def rpc(method,params,effects=(),error=None):
        key = f"h:{uuid4()}"
        send(dict(type="request",id=key,method=method,params=params))
        for host_method,host_params,result in effects:
            frame = read()
            assert (frame["type"],frame["method"],frame["params"]) == ("request",host_method,host_params), frame
            send(dict(type="response",id=frame["id"],result=result))
        result = read()
        assert result["id"] == key, result
        if error:
            assert error in result["error"]["message"], result
            return None
        assert "error" not in result, result
        return result["result"]

    def launch(session,command,prefs=None,effects=(),error=None):
        return rpc("session.open",{"sessionId":session,"commandName":command,"preferences":prefs or {}},effects,error)

    def action(session,aid,effects=()):
        return rpc("session.call",{"sessionId":session,"operation":"extension:invoke-action","payload":{"actionId":aid}},effects)

    def item_action(view,name,action_label):
        row = next(row for section in view["root"]["children"] for row in section.get("children",[]) if row["props"]["title"] == name)
        return next(action["id"] for action in view["actions"] if action["id"] in row["props"]["actionIds"] and action["title"] == action_label)

    worker = Thread(target=collect,daemon=True)
    worker.start()
    with handle:
        try:
            identity = "com.tezbar.native.figma-files"
            assert read()["id"] == identity
            assert rpc("initialize",{"protocol":1,"extensionId":identity,"platform":platform,"dataDir":folder,"tempDir":folder,"packageDir":folder,
                "grantedCapabilities":["clipboard.read","clipboard.write","shell.open"]})["ready"]
            assert "personal access token" in json.dumps(launch("setup","index"))
            fake_url = f"{FIGMA}design/clipboard123/Design?node-id=2-8"
            effects = [("host.clipboard.read",{"format":"text"},fake_url),("host.shell.open",{"target":fake_url},True)]
            assert launch("paste","open-file-url-from-clipboard",effects=effects)["mode"] == "no-view"
            launch("invalid","open-file-url-from-clipboard",effects=[("host.clipboard.read",{"format":"text"},"https://figma.com.example.test/design/abc")],error="does not contain a Figma")
            if origin:
                dashboard = launch("figma","index",{"PERSONAL_ACCESS_TOKEN":TOKEN,"TEAM_ID":"123"})
                description = json.dumps(dashboard)
                assert "Fixture Design / Review" in description and "Group / Nested Folder" in description and TOKEN not in description
                action("figma",item_action(dashboard,"Fixture Board","Open in Figma"),[("host.shell.open",{"target":f"{FIGMA}board/board123"},True)])
                starred = action("figma",item_action(dashboard,"Fixture Board","Star File"))
                assert starred["root"]["children"][0]["props"]["title"] == "Starred"
                filtered = rpc("session.call",{"sessionId":"figma","operation":"extension:search-text-changed","payload":{"searchText":"Nested"}})
                assert "Fixture Board" in json.dumps(filtered) and "Fixture Design" not in json.dumps(filtered)
                menu = launch("menu","menu-bar")
                assert menu["root"]["type"] == "MenuBarExtra"
                assert all(section["children"][0]["props"]["title"] == "Fixture Board" for section in menu["root"]["children"])
            else:
                assert launch("menu","menu-bar")["root"]["type"] == "MenuBarExtra"
            rpc("shutdown",{})
            assert handle.wait(timeout=10) == 0
        finally:
            if handle.poll() is None:
                handle.kill()
            worker.join(timeout=5)


if __name__ == "__main__":
    binary = Path(sys.argv[1]).resolve()
    with TemporaryDirectory() as folder:
        if "--production" in sys.argv:
            run(binary,folder)
        else:
            with ThreadingHTTPServer(("127.0.0.1",0),Provider) as provider:
                worker = Thread(target=provider.serve_forever,daemon=True)
                worker.start()
                try:
                    run(binary,folder,f"http://127.0.0.1:{provider.server_port}/")
                finally:
                    provider.shutdown()
                    worker.join(timeout=5)
            paths = {path for path,_ in Provider.calls}
            assert paths == {"/v2/teams/123/folders","/v2/folders/1/files","/v2/folders/1/folders","/v2/folders/2/files","/v2/folders/2/folders"}
            assert all(query == {"branch_data":["true"]} for path,query in Provider.calls if path.endswith("/files"))
    print("Three Figma File Search JSONL commands passed")
