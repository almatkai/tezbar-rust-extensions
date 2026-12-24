"""Exercise Granola against a synthetic loopback HTTP service."""
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Thread
from urllib.parse import parse_qs, urlsplit

from protocol import Worker, action, titles

A = "not_A0000000000001"
B = "not_B0000000000002"
C = "not_C0000000000003"
LIST = "/v1/notes"
CURSOR = "opaque+/=?&next"
KEY = "grn_SYNTHETIC"


def note(note_id, title):
    return dict(id=note_id, title=title, created_at="2026-11-18T12:00:00Z", deleted_at=None)


def meeting(note_id, summary, attendees, **private):
    return dict(id=note_id, summary_text=summary, summary_markdown=f"**{summary}**",
                folder_membership=[{"name": "Synthetic plans"}], attendees=attendees, **private)


def turn(line, name=None):
    return dict(speaker=dict(source="microphone", diarization_label="Speaker A", name=name), text=line)


def page(key, values, cursor=None, *, has_more=None):
    return {key: values, "hasMore": cursor is not None if has_more is None else has_more,
            "cursor": cursor}


@contextmanager
def server():
    calls = []
    routes = {}
    defaults = {
        (LIST, None): page("notes", [note(A, "Synthetic kickoff")], CURSOR),
        (LIST, CURSOR): page("notes", [note(A, "Duplicate"), note(B, None)]),
        (f"{LIST}/{A}", None): meeting(
            A, "Synthetic cobalt summary",
            [{"name": "Alex Chen", "email": "alex@example.test"}],
            private_notes_markdown="Synthetic private note.",
        ),
        (f"{LIST}/{B}", None): meeting(
            B, "Synthetic follow-up summary",
            [{"name": "Alex Chen", "email": "alex@another.test"},
             {"name": None, "email": "speaker@gmail.com"}],
        ),
        (f"{LIST}/{A}/transcript", None): page("transcript", [turn("Synthetic first turn.")], CURSOR),
        (f"{LIST}/{A}/transcript", CURSOR): page("transcript", [turn("Synthetic second turn.", "Alex")]),
        (f"{LIST}/{B}/transcript", None): (403, {"error": "INTERNAL_MARKER"}, {}),
    }

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            assert self.headers.get("Authorization") == f"Bearer {KEY}"
            url = urlsplit(self.path)
            query = parse_qs(url.query, strict_parsing=True) if url.query else {}
            calls.append((url.path, query))
            key = (url.path, query.get("cursor", [None])[0])
            response = routes.get(key, defaults.get(key, (404, {}, {})))
            status, body, headers = response if isinstance(response, tuple) else (200, response, {})
            payload = body if isinstance(body, bytes) else json.dumps(body).encode()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            for name, value in headers.items():
                self.send_header(name, value)
            self.end_headers()
            try:
                self.wfile.write(payload)
            except (BrokenPipeError, ConnectionResetError):
                pass

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as http:
        thread = Thread(target=http.serve_forever, daemon=True)
        thread.start()
        try:
            yield http.server_port, calls, routes
        finally:
            http.shutdown()
            thread.join()


def assert_problem(worker, prefs, session, message):
    view = worker.open(session, "search-notes", prefs=prefs)
    markdown = view["root"]["props"]["markdown"]
    assert message in markdown and "INTERNAL_MARKER" not in markdown, view


def exercise(bin_path, trace_path):
    with server() as (port, requests, routes), TemporaryDirectory() as directory:
        folder = Path(directory)
        prefs = {"apiKey": KEY + " ", "createdBefore": "2026-12-01"}
        environment = {"TEZBAR_GRANOLA_FIXTURE_PORT": str(port)}
        with trace_path.open("w", encoding="utf-8") as trace, Worker(
            bin_path, folder, trace, environment=environment
        ) as worker:
            search = worker.open("search-notes", prefs=prefs)
            assert titles(search) == ["Synthetic kickoff", "Untitled meeting"]
            assert requests[:2] == [
                (LIST, {"page_size": ["20"], "created_before": ["2026-12-01"]}),
                (LIST, {"page_size": ["20"], "created_before": ["2026-12-01"], "cursor": [CURSOR]}),
            ]
            assert {path for path, _ in requests[2:]} == {f"{LIST}/{A}", f"{LIST}/{B}"}
            search = worker.call("search-notes", "search-text-changed", searchText="cobalt")
            assert titles(search) == ["Synthetic kickoff"]
            detail = worker.act("search-notes", action(search, "View Meeting", "Synthetic kickoff"))
            markdown = detail["root"]["props"]["markdown"]
            assert "Synthetic cobalt summary" in markdown and "Synthetic private note" not in markdown
            preview = worker.act("search-notes", action(detail, "View Transcript"))
            assert "Synthetic second turn" in preview["root"]["props"]["markdown"]
            worker.act("search-notes", action(preview, "Copy Transcript"))
            assert "Speaker A: Synthetic first turn." in worker.calls[-1][1]["text"]
            assert "Alex: Synthetic second turn." in worker.calls[-1][1]["text"]
            assert "Synthetic cobalt summary" in worker.act(
                "search-notes", action(preview, "Back to Meeting"))["root"]["props"]["markdown"]

            people = worker.open("search-people", prefs=prefs)
            assert titles(people).count("Alex Chen") == 2
            assert "speaker@gmail.com" in titles(people)
            companies = worker.open("search-companies", prefs=prefs)
            assert titles(companies) == ["another.test", "example.test"]
            company = worker.act("search-companies", action(companies, "Open Meeting History", "example.test"))
            assert "Synthetic kickoff" in company["root"]["props"]["markdown"]

            for command in ("export-notes", "export-transcripts"):
                view = worker.open(command, prefs=prefs)
                view = worker.act(command, action(view, "Select Meeting", "Synthetic kickoff"))
                worker.act(command, action(view, "Copy Selected as Markdown"))
                copied = worker.calls[-1][1]["text"]
                if command == "export-notes":
                    assert "**Synthetic cobalt summary**" in copied and "Synthetic private note." in copied
                else:
                    assert "Synthetic second turn" in copied
                    view = worker.act(command, action(view, "Select Meeting", "Untitled meeting"))
                    before = len(worker.calls)
                    worker.act(command, action(view, "Copy Selected as Markdown"), error="Granola denied access")
                    assert len(worker.calls) == before

            local = folder / "offline.json"
            local.write_text(json.dumps({"notes": [{"title": "Synthetic offline"}]}))
            before = len(requests)
            offline = worker.open("offline", "search-notes", prefs=dict(prefs, collectionPath=str(local)))
            assert titles(offline) == ["Synthetic offline"] and len(requests) == before
            assert_problem(worker, dict(prefs, apiKey=KEY + "\nX-Bad: injected"), "injected", "starts with grn_")
            assert_problem(worker, dict(prefs, createdBefore="2026-12-01&cursor=bad"), "date", "YYYY-MM-DD")
            assert len(requests) == before

            for status, expected in [(401, "rejected the API key"), (403, "denied access"),
                                     (429, "rate limiting"), (500, "temporarily unavailable")]:
                routes[(LIST, None)] = (status, {"error": "INTERNAL_MARKER"}, {})
                assert_problem(worker, prefs, f"status-{status}", expected)
            routes[(LIST, None)] = (302, {}, {"Location": f"http://127.0.0.1:{port}/redirected"})
            assert_problem(worker, prefs, "redirect", "unexpected redirect")
            assert all(path != "/redirected" for path, _ in requests)
            routes[(LIST, None)] = (200, b"x" * (1024 * 1024 + 1), {})
            assert_problem(worker, prefs, "oversized", "exceeds 1 MiB")
            routes[(LIST, None)] = page("notes", [note("not_/../../elsewhere", "Malformed")])
            assert_problem(worker, prefs, "bad-id", "invalid note ID")
            routes[(LIST, None)] = page("notes", [], has_more=True)
            assert_problem(worker, prefs, "missing-cursor", "missing or oversized")
            routes[(LIST, None)] = page("notes", [], CURSOR)
            routes[(LIST, CURSOR)] = page("notes", [], CURSOR)
            assert_problem(worker, prefs, "cursor-loop", "repeated pagination cursor")
            routes[(LIST, CURSOR)] = page("notes", [note(A, "Available"), note(C, "Unavailable")], "three")
            routes[(LIST, "three")] = page("notes", [], "four")
            partial = worker.open("partial", "search-notes", prefs=prefs)
            assert titles(partial) == ["Available", "Showing up to 60 recent Granola meetings",
                                       "Some meetings became unavailable during import"]
            assert not any(query.get("cursor") == ["four"] for _, query in requests)
            routes[(f"{LIST}/{A}/transcript", CURSOR)] = page("transcript", [], CURSOR)
            detail = worker.act("partial", action(partial, "View Meeting", "Available"))
            worker.act("partial", action(detail, "View Transcript"), error="repeated pagination cursor")
        proof = trace_path.read_text(encoding="utf-8")
        # The host hands over the key with the preferences; nothing the extension sends may repeat it.
        sent = [line for line in proof.splitlines() if json.loads(line)["direction"] == "worker"]
        assert sent and KEY not in "".join(sent) and "INTERNAL_MARKER" not in proof
