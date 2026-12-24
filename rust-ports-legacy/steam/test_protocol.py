"""Verify all four beta.24 Steam commands with an isolated fake host."""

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


APP = 620
USER = "76561197960265728"
TOKEN = "steam-fixture-key"


class Provider(BaseHTTPRequestHandler):
    calls = []

    def log_message(self, *_):
        pass

    def do_GET(self):
        target = urlsplit(self.path)
        path, query = target.path, parse_qs(target.query)
        self.calls.append((path, query))
        if path == "/":
            self.send_response(200)
            self.send_header("Set-Cookie", "sessionid=abc123; Path=/; HttpOnly")
            self.end_headers()
            return
        if path == "/search/SearchCommunityAjax":
            assert "sessionid=abc123" in self.headers["Cookie"] and query["sessionid"] == ["abc123"]
            result = {"success": 1, "html": '<a class="searchPersonaName" href="https://steamcommunity.com/id/fixture">Fixture User</a>'}
        elif path == "/api/storesearch/":
            result = {"items": [{"id": APP, "name": "Fixture Game", "metascore": "91"}]}
        elif path == "/api/appdetails":
            result = {str(APP): {"success": True, "data": {"name": "Fixture Game", "short_description": "Synthetic <b>game</b>", "is_free": True}}}
        elif path.endswith("/GetNumberOfCurrentPlayers/v1/"):
            result = {"response": {"player_count": 13}}
        elif path.endswith("/ResolveVanityURL/v1/"):
            assert query["key"] == [TOKEN]
            result = {"response": {"success": 1, "steamid": USER}}
        elif path.endswith("/GetOwnedGames/v1/"):
            assert query["key"] == [TOKEN] and query["steamid"] == [USER]
            result = {"response": {"game_count": 1, "games": [{"appid": APP, "name": "Fixture Game", "playtime_forever": 65}]}}
        elif path.endswith("/GetPlayerSummaries/v2/"):
            assert query["key"] == [TOKEN] and query["steamids"] == [USER]
            result = {"response": {"players": [{"steamid": USER, "personaname": "Fixture Profile"}]}}
        elif path.endswith(("/GetGamesByConcurrentPlayers/v1/", "/GetMostPlayedGames/v1/")):
            result = {"response": {"ranks": [{"rank": 1, "appid": APP, "concurrent_in_game": 13, "peak_in_game": 30}]}}
        elif path.endswith("/GetItems/v1/"):
            assert json.loads(query["input_json"][0])["ids"] == [{"appid": APP}]
            result = {"response": {"store_items": [{"appid": APP, "name": "Fixture Game", "type": 0}]}}
        else:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(json.dumps(result).encode())


def run(binary, folder, origin=None, live=False):
    env = dict(os.environ)
    env.pop("TEZBAR_STEAM_FIXTURE", None)
    if origin:
        env["TEZBAR_STEAM_FIXTURE"] = origin
    identity = "com.tezbar.native.steam"
    platform = "aarch64-apple-darwin" if sys.platform == "darwin" else "x86_64-pc-windows-msvc"
    with subprocess.Popen([binary], env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as process:
        frames = Queue()

        def collect():
            for line in process.stdout:
                try:
                    frames.put(json.loads(line))
                except ValueError as error:
                    frames.put(error)

        def read():
            frame = frames.get(timeout=60)
            if isinstance(frame, Exception):
                raise frame
            return frame

        def send(item):
            process.stdin.write((json.dumps(item) + "\n").encode())
            process.stdin.flush()

        def request(method, params, effect=None, error=None):
            key = f"h:{uuid4()}"
            send(dict(type="request", id=key, method=method, params=params))
            if effect:
                name, arguments = effect
                call = read()
                assert (call["type"], call["method"], call["params"]) == ("request", name, arguments), call
                send(dict(type="response", id=call["id"], result={"ok": True}))
            response = read()
            assert response["id"] == key, response
            if error:
                assert error in response["error"]["message"], response
                return
            assert "error" not in response, response
            return response["result"]

        def launch(session, command, prefs=None):
            return request("session.open", {"sessionId": session, "commandName": command, "preferences": prefs or {}})

        def search(session, query):
            return request("session.call", {"sessionId": session, "operation": "extension:search-text-changed",
                "payload": {"searchText": query}})

        def invoke(session, item, values=None, effect=None, error=None):
            return request("session.call", {"sessionId": session, "operation": "extension:invoke-action",
                "payload": {"actionId": item, "formValues": values or {}}}, effect, error)

        def action(view, title):
            return next(item["id"] for item in view["actions"] if item["title"] == title)

        def rows(view):
            return [item["props"] for item in view["root"]["children"] if item["type"] == "List.Item"]

        worker = Thread(target=collect, daemon=True)
        worker.start()
        try:
            hello = read()
            assert hello["id"] == identity and hello["protocol"] == 1
            assert request("initialize", {"protocol": 1, "extensionId": identity, "platform": platform,
                "dataDir": folder, "tempDir": folder, "packageDir": folder,
                "grantedCapabilities": ["shell.open", "clipboard.write"]})["ready"]
            launch("search", "steam")
            setup = launch("setup", "my-games")
            invoke("setup", action(setup, "Get Steam Web API Key"), effect=("host.shell.open", {"target": "https://steamcommunity.com/dev/apikey"}))
            launch("people", "search-users")
            if origin:
                games = search("search", "Fixture Game")
                assert rows(games)[0]["subtitle"] == "Metascore 91"
                detail = invoke("search", action(games, "View Game Details"))
                assert "Synthetic game" in detail["root"]["props"]["markdown"] and "Playing now** 13" in detail["root"]["props"]["markdown"]
                invoke("search", action(detail, "Copy Store Link"), effect=("host.clipboard.write", {"text": f"https://store.steampowered.com/app/{APP}/"}))
                invoke("search", action(games, "Open Store Page"), error="no longer available")
                library = launch("library", "my-games", {"token": TOKEN, "steamid": "fixture", "launchOnEnter": True})
                assert rows(library)[0]["subtitle"] == "1 h 5 m played"
                launch_id = action(library, "Launch in Steam")
                assert rows(library)[0]["actionIds"][0] == launch_id
                invoke("library", launch_id, effect=("host.shell.open", {"target": f"steam://rungameid/{APP}"}))
                pinned = invoke("library", action(library, "Pin Game"))
                assert action(pinned, "Unpin Game") in rows(pinned)[0]["actionIds"]
                now = launch("charts", "most-played")
                assert rows(now)[0]["title"] == "1. Fixture Game"
                select = now["root"]["props"]["searchBarAccessory"]["props"]["actionId"]
                assert rows(invoke("charts", select, {"value":"weekly"}))
                people = search("people", "Fixture User")
                assert rows(people)[0]["title"] == "Fixture User"
                invoke("people", action(people, "Open Steam Profile"), effect=("host.shell.open", {"target": "https://steamcommunity.com/id/fixture/"}))
                launch("named", "search-users", {"token":TOKEN})
                assert rows(search("named", USER))[0]["title"] == "Fixture Profile"
                assert TOKEN not in json.dumps(library)
            elif live:
                games = search("search", "portal")
                assert any(row["title"] == "Portal 2" for row in rows(games)), games
                assert rows(launch("charts", "most-played"))
            request("shutdown", {})
            assert process.wait(timeout=10) == 0
        finally:
            if process.poll() is None:
                process.kill()
            worker.join(timeout=5)


if __name__ == "__main__":
    binary = Path(sys.argv[1]).resolve()
    with TemporaryDirectory() as folder:
        if "--live" in sys.argv or "--production" in sys.argv:
            run(binary,folder,live="--live" in sys.argv)
        else:
            with ThreadingHTTPServer(("127.0.0.1",0),Provider) as server:
                worker = Thread(target=server.serve_forever,daemon=True)
                worker.start()
                try:
                    run(binary,folder,f"http://127.0.0.1:{server.server_port}/")
                finally:
                    server.shutdown()
                    worker.join(timeout=5)
            assert any(path.endswith("/GetMostPlayedGames/v1/") for path,_ in Provider.calls)
    print("Steam beta.24 JSONL checks passed")
