"""Stands in for a browser with a DevTools connection. Started by the capture tests only.

What a page does depends on its host: missing.example does not resolve, dialog.example opens a
dialog before it finishes loading, huge.example is higher than a browser can draw,
empty.example gives no picture and dead.example loses the browser."""
import base64
import hashlib
import json
import os
from pathlib import Path
import socket
import struct
import sys

PNG = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==")


def exactly(pipe, count):
    data = pipe.read(count)
    if len(data) < count:
        raise EOFError
    return data


def receive(pipe):
    """The text of one masked client message."""
    first, second = exactly(pipe, 2)
    size = second & 127
    if size == 126:
        size = struct.unpack(">H", exactly(pipe, 2))[0]
    elif size == 127:
        size = struct.unpack(">Q", exactly(pipe, 8))[0]
    mask = exactly(pipe, 4)
    data = bytes(byte ^ mask[at % 4] for at, byte in enumerate(exactly(pipe, size)))
    if first & 15 == 8:
        raise EOFError
    return data.decode()


def main():
    given = dict(argument.lstrip("-").partition("=")[::2] for argument in sys.argv[1:])
    log = Path(os.environ["TEZBAR_FAKE_LOG"])
    notes = [{"arguments": sys.argv[1:], "profileWasEmpty": not list(Path(given["user-data-dir"]).iterdir())}]
    server = socket.create_server(("127.0.0.1", 0))
    server.settimeout(30)
    ready = Path(given["user-data-dir"]) / "DevToolsActivePort"
    ready.write_text(f"{server.getsockname()[1]}\n/devtools/browser/test", encoding="utf-8")
    link, _ = server.accept()
    link.settimeout(30)
    pipe = link.makefile("rb")
    key = ""
    while (line := pipe.readline().decode().strip()):
        name, _, value = line.partition(":")
        if name.lower() == "sec-websocket-key":
            key = value.strip()
    accept = base64.b64encode(hashlib.sha1((key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()).digest()).decode()
    link.sendall(f"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n".encode())

    def send(message):
        data = json.dumps(message).encode()
        head = bytes([0x81, len(data)]) if len(data) < 126 else b"\x81\x7e" + struct.pack(">H", len(data))
        link.sendall(head + data)

    page = ""
    try:
        while True:
            call = json.loads(receive(pipe))
            method, params, result = call["method"], call["params"], {}
            notes.append({"method": method, "params": params, "session": call.get("sessionId")})
            if method == "Browser.close":
                break
            if method == "Target.createTarget":
                result = {"targetId": "T1"}
            elif method == "Target.attachToTarget":
                result = {"sessionId": "S1"}
            elif method == "Page.enable":
                send({"method": "Page.loadEventFired", "params": {}})  # Of the blank page.
            elif method == "Page.navigate":
                page = params["url"].split("/")[2]
                if page == "dead.example":
                    break
                result = {"frameId": "F", **({"errorText": "net::ERR_NAME_NOT_RESOLVED"} if page == "missing.example" else {})}
            elif method == "Page.getLayoutMetrics":
                result = {"cssContentSize": {"width": 1280, "height": 99999 if page == "huge.example" else 2345.5}}
            elif method == "Page.captureScreenshot":
                result = {"data": "" if page == "empty.example" else base64.b64encode(PNG).decode()}
            send({"id": call["id"], "result": result, "sessionId": call.get("sessionId")})
            if method == "Page.navigate":
                send({"method": "Page.javascriptDialogOpening" if page == "dialog.example" else "Page.loadEventFired", "params": {}})
            if method == "Page.handleJavaScriptDialog":
                send({"method": "Page.loadEventFired", "params": {}})
    except (EOFError, OSError):
        notes.append({"method": "connection lost"})
    finally:
        with log.open("a", encoding="utf-8") as out:
            out.write(json.dumps(notes) + "\n")


main()
