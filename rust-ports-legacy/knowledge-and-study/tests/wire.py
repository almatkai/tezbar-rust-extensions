"""Synthetic Tezbar host for real extension subprocesses."""

import json
import os
import subprocess
from pathlib import Path
from queue import Queue
from threading import Thread
from uuid import uuid4

ROOT = Path(__file__).resolve().parents[1]


def manifest(slug):
    return json.loads((ROOT / slug / "extension.json").read_bytes())


class Process:
    def __init__(self, binary, directory, effects=None, **env):
        self.binary = binary
        self.directory = directory.resolve()
        self.directory.mkdir()
        self.meta = manifest(binary.name)
        self.effects = effects or {}
        self.calls = []
        self.env = dict(os.environ, HOME=str(self.directory), TMPDIR=str(self.directory),
                        NO_PROXY="", HTTPS_PROXY="http://127.0.0.1:1",
                        HTTP_PROXY="http://127.0.0.1:1", ALL_PROXY="http://127.0.0.1:1", **env)
        self.frames = Queue()

    def __enter__(self):
        self.pipe = subprocess.Popen([self.binary], stdin=subprocess.PIPE, stdout=subprocess.PIPE, env=self.env)

        def read():
            try:
                for line in self.pipe.stdout:
                    self.frames.put(json.loads(line))
            except Exception as error:
                self.frames.put(error)
            finally:
                self.frames.put(EOFError(self.binary.name))

        Thread(target=read, daemon=True).start()
        try:
            hello = self.frame()
            assert (hello["type"], hello["id"], hello["version"], hello["protocol"]) == (
                "hello", self.meta["id"], self.meta["version"], 1)
            assert self.request("initialize", protocol=1, platform="aarch64-apple-darwin", reason="command",
                                extensionId=self.meta["id"], packageDir=str(ROOT / self.binary.name),
                                dataDir=str(self.directory), tempDir=str(self.directory),
                                grantedCapabilities=self.meta["capabilities"])["ready"]
            return self
        except BaseException:
            self.__exit__(Exception, None, None)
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
        value = self.frames.get(timeout=22)
        if isinstance(value, Exception):
            raise value
        return value

    def send(self, value):
        self.pipe.stdin.write((json.dumps(value) + "\n").encode())
        self.pipe.stdin.flush()

    def request(self, method, *, error=None, **params):
        token = f"h:{uuid4()}"
        self.send(dict(type="request", id=token, method=method, params=params))
        while True:
            frame = self.frame()
            if frame["type"] == "request":
                called = frame["method"]
                assert called.removeprefix("host.") in self.meta["capabilities"], frame
                self.calls.append((called, frame["params"]))
                self.send(dict(type="response", id=frame["id"], result=self.effects[called](frame["params"])))
            elif frame["type"] == "response":
                assert frame["id"] == token, frame
                if error:
                    assert error in frame["error"]["message"], frame
                    return None
                assert "error" not in frame, frame
                return frame["result"]
            else:
                assert frame["type"] in ("event", "cancel"), frame

    def open(self, session, command, *, preferences=None):
        return self.request("session.open", sessionId=session, commandName=command,
                            argumentValues={}, preferences=preferences or {}, launchContext={})

    def act(self, session, action_id, *, error=None, **values):
        return self.request("session.call", sessionId=session, operation="extension:invoke-action",
                            payload=dict(actionId=action_id, formValues=values), error=error)

    def search(self, session, text):
        return self.request("session.call", sessionId=session, operation="extension:search-text-changed",
                            payload=dict(searchText=text))


def walk(node):
    yield node
    for child in node.get("children", []):
        yield from walk(child)


def fields(view):
    return {node["props"]["id"]: node["props"] for node in walk(view["root"])
            if node["type"].startswith("Form.") and "id" in node["props"]}


def rows(view):
    return [node["props"] for node in walk(view["root"]) if node["type"] == "List.Item"]


def titles(view):
    return [item["title"] for item in rows(view)]


def action(view, title, row_title=None):
    actions = view["actions"]
    if row_title is not None:
        row = next(item for item in rows(view) if item["title"] == row_title)
        actions = [item for item in actions if item["id"] in row["actionIds"]]
    return next(item["id"] for item in actions if item["title"] == title)
