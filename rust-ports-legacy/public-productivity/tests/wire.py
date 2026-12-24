"""Beta.24 worker JSONL fixture adapted from the Wave 11 search-and-music lane."""
import json
import os
from pathlib import Path
from queue import Queue
import subprocess
import sys
from threading import Thread
from uuid import uuid4

ROOT = Path(__file__).resolve().parents[1]
BINS = ROOT / "fixture-bin"
TARGET = "x86_64-pc-windows-msvc" if os.name == "nt" else "aarch64-apple-darwin"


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
        self.env = dict(os.environ, TEZBAR_PUBLIC_PRODUCTIVITY_FIXTURE_ORIGIN=origin)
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
                        host_method.removeprefix("host.") in self.manifest["capabilities"] or
                        host_method == "host.selection.read" and "selection" in self.manifest["capabilities"]), frame
                self.calls.append((host_method, frame["params"]))
                result = self.effects[host_method](frame["params"])
                if isinstance(result, Exception):
                    self.send(dict(type="response", id=frame["id"], error={"code":"host-error", "message":str(result)}))
                else:
                    self.send(dict(type="response", id=frame["id"], result=result))
            elif frame["type"] == "response":
                assert frame["id"] == request_id, frame
                if error:
                    assert error in frame["error"]["message"], frame
                    return None
                assert "error" not in frame, frame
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


def rows(view):
    def walk(node):
        if node["type"] in ("List.Item", "Grid.Item"):
            yield node["props"]
        for child in node.get("children", []):
            yield from walk(child)
    return list(walk(view["root"]))


def titles(view):
    return [row["title"] for row in rows(view)]


def action(view, title, row_title=None):
    options = view["actions"]
    if row_title is not None:
        item = next(item for item in rows(view) if item["title"] == row_title)
        options = [a for a in options if a["id"] in item["actionIds"]]
    return next(a["id"] for a in options if a["title"] == title)


