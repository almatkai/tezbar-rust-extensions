"""Protocol tests for the communication-02 lane. Run through tools/verify.py.

Web requests go to a local server, Himalaya is a few small scripts in a temporary folder, and every
link, copy and question ends in this file. So nothing here can reach an account, a mailbox, a
workspace, a browser or the clipboard.
"""
from collections import namedtuple
from contextlib import contextmanager
from email import message_from_bytes
from email.policy import default as modern
import base64
import json
import os
from pathlib import Path
import struct
import sys
from threading import Event
import time
from urllib.parse import parse_qsl, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]


# --- helpers ----------------------------------------------------------------------------------

Call = namedtuple("Call", "key query headers sent raw")
DROP = object()


class Site:
    """Canned answers by "METHOD host/path". An answer is JSON data, a finished (status, body), or a
    function of the call that returns one of these. DROP closes the connection without an answer."""

    def __init__(self, table):
        self.table, self.down, self.calls = table, None, []

    def __call__(self, method, host, path, query, headers, body):
        try:
            sent = json.loads(body)
        except ValueError:
            sent = None
        call = Call(f"{method} {host}{unquote(path)}", dict(parse_qsl(query, keep_blank_values=True)),
                    {name.lower(): value for name, value in headers.items()}, sent, body)
        self.calls.append(call)
        answer = self.down or self.table.get(call.key, (404, "nothing here"))
        if callable(answer):
            answer = answer(call)
        if answer is DROP:
            raise ConnectionError("dropped on purpose")
        return answer if isinstance(answer, tuple) else (200, answer)

    def of(self, key):
        return [call for call in self.calls if call.key == key]


@contextmanager
def drive(data, slug, site=None, secrets=(), effects=None, env=None):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret may
    be in a view, a host call or a file."""
    say = {"response": 1}
    host = {"host.shell.open": True, "host.clipboard.write": True, "host.settings.open": True,
            "host.clipboard.read": "", "host.dialog.confirm": lambda _: dict(say), **(effects or {})}
    store = data / "store"
    with web(site or Site({})) as (origin, _), Port(BINS, LANE, slug, store, host, origin, env) as port:
        port.say, port.now, port.replies, inner = say, {}, [], port.request

        def request(method, **params):
            reply = inner(method, **params)
            port.replies.append(reply)
            if isinstance(reply, dict) and "root" in reply:
                port.now[params["sessionId"]] = reply
            return reply
        port.request = request
        yield port
        shown = json.dumps([port.replies, port.calls], ensure_ascii=False)
        for secret in secrets:
            assert secret not in shown, f"{secret} was shown"
    for file in store.rglob("*"):
        if file.is_file():
            raw = file.read_bytes()
            for secret in secrets:
                assert secret.encode() not in raw, f"{secret} is readable in {file.name}"


def item(view, title):
    found = [i for i in items(view) if i["title"] == title]
    assert found, f"No row {title!r} in {titles(view)}"
    return found[0]


def press(port, session, title, row=None, /, **values):
    """Uses an action. Every drawing gives its actions new ids, so like a user this presses what is
    on the screen now."""
    view = port.now[session]
    return port.act(session, action(view, title, row and item(view, row)), **values)


def choose(port, session, value):
    return port.act(session, port.now[session]["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value=value)


def back(port, session):
    return port.act(session, port.now[session]["root"]["props"]["backActionId"])


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def notice(reply):
    return " ".join(f"{e.get('title') or ''} {e.get('message') or ''}" for e in reply.get("effects") or [])


def failed(reply):
    return any(e.get("style") == "failure" for e in reply.get("effects") or [])


def extras(row):
    return [extra["text"] if "text" in extra else extra["tag"]["value"] for extra in row.get("accessories") or []]


def offers(view, row=None):
    ids = item(view, row)["actionIds"] if row else view["root"]["props"]["actionIds"]
    return [a["title"] for a in view["actions"] if a["id"] in ids]


def facts(view):
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(view["root"]) if n["type"].endswith("Metadata.Label")}


def says(view):
    """The text of an empty list or of a Detail."""
    root = view["root"]
    if root["type"] == "Detail":
        return root["props"]["markdown"].replace("\\", "")
    return " ".join(f"{e['title']} {e['description']}" for e in items(view, "List.EmptyView"))


def fields(view):
    assert view["root"]["type"] == "Form", f"{view['root']['type']}: {says(view)}"
    return {n["props"]["id"]: n["props"] for n in nodes(view["root"]) if n["props"].get("id")}


def errors(view):
    return {name for name, props in fields(view).items() if props.get("error")}


def options(view, field):
    node = next(n for n in nodes(view["root"]) if n["props"].get("id") == field)
    return {child["props"]["value"]: child["props"]["title"] for child in node["children"]}


def host(port, method):
    return [params for name, params in port.calls if name == method]


def asked(port):
    return host(port, "host.dialog.confirm")


def opened(port):
    return [params["target"] for params in host(port, "host.shell.open")]


def copied(port):
    return host(port, "host.clipboard.write")[-1]["text"]


TROUBLE = [(503, "<h1>down"), (429, "", {"Retry-After": "9"}), (404, "no"), (200, "<html>not json"), DROP]


def readable(view):
    text = says(view)
    assert "Refresh" in [a["title"] for a in view["actions"]] and len(text) > 20 and "<h" not in text, view["root"]


def recover(port, site, command, **given):
    """Opens the command while the service fails in every way, then the last try works."""
    for down in TROUBLE:
        site.down = down
        session, view = port.open(command, **given)
        readable(view)
    site.down = None
    return session, press(port, session, "Refresh")


def refused(port, session, title, row=None, /, **values):
    """Presses the action and says no to its question. Returns the question."""
    before = len(asked(port))
    port.say["response"] = 0
    reply = press(port, session, title, row, **values)
    port.say["response"] = 1
    assert len(asked(port)) == before + 1 and not failed(reply) and not notice(reply), notice(reply)
    return asked(port)[-1]


# --- BBC News Headlines -------------------------------------------------------------------------

BBC = "GET feeds.bbci.co.uk/news/rss.xml"


def test_bbc_headlines(data):
    feed = """<?xml version="1.0" encoding="UTF-8"?><rss version="2.0"><channel><title>BBC News</title>
        <item><title><![CDATA[Rain & wind]]></title><link>https://www.bbc.co.uk/news/1?at=rss</link><pubDate>Wed, 10 Jun 2026 12:00:00 GMT</pubDate></item>
        <item><title>Дождь</title><link>https://www.bbc.co.uk/news/2</link></item>
        <item><title>Trap</title><link>file:///etc/passwd</link></item></channel></rss>"""
    site = Site({BBC: (200, feed)})
    with drive(data, "bbc-news-headlines", site) as port:
        session, view = recover(port, site, "bbc-news")
        assert titles(view) == ["Rain & wind", "Дождь"] and extras(item(view, "Rain & wind"))[0].startswith("2026-06-1")
        press(port, session, "Open in Browser", "Rain & wind")
        assert opened(port) == ["https://www.bbc.co.uk/news/1?at=rss"]
        press(port, session, "Copy Link", "Дождь")
        assert copied(port) == "https://www.bbc.co.uk/news/2"
        site.table[BBC] = (200, "<rss><channel/></rss>")
        readable(press(port, session, "Refresh"))
        port.effects["host.shell.open"] = False
        site.table[BBC] = (200, feed)
        press(port, session, "Refresh")
        assert failed(press(port, session, "Open in Browser", "Дождь"))


# --- Horoscope ----------------------------------------------------------------------------------

STARS = "GET freehoroscopeapi.com/api/v1/get-horoscope/"


def test_horoscope(data):
    answer = lambda call: {"data": {"date": "2026-06-10", "horoscope": f"A *good* time for {call.query['sign']}."}}
    site = Site({STARS + period: answer for period in ("daily", "weekly", "monthly")})
    own = {"default_sign": "leo"}
    with drive(data, "horoscope", site) as port:
        session, view = recover(port, site, "daily-horoscope", preferences=own)
        assert "Leo – Daily Horoscope" in says(view) and "A *good* time for leo." in says(view)
        assert facts(view) == {"Sign": "Leo", "Period": "Daily", "Date": "2026-06-10"}
        press(port, session, "Copy Horoscope")
        assert copied(port) == "A *good* time for leo."
        # The argument wins over the setting.
        for command, period in [("weekly-horoscope", "Weekly"), ("monthly-horoscope", "Monthly")]:
            _, view = port.open(command, preferences=own, arguments={"sign": "pisces"})
            assert f"Pisces – {period}" in says(view) and "for pisces" in says(view)
        session, view = port.open("daily-horoscope")
        assert "Choose a Sign" in says(view)
        press(port, session, "Open Settings")
        assert host(port, "host.settings.open")
        site.down = (400, {"message": "bad"})
        assert "Unknown Sign" in says(port.open("daily-horoscope", preferences={"default_sign": "cat"})[1])
        site.down = (200, {"data": {"horoscope": ""}})
        readable(port.open("daily-horoscope", preferences=own)[1])


# --- Deutscher Wetterdienst ---------------------------------------------------------------------

FILM = "GET www.dwd.de/DWD/wetter/radar/radfilm_brd_akt.gif"


def film(count):
    """A GIF whose pictures are not really compressed: a code for each pixel."""
    palette = bytes(part for shade in range(128) for part in (shade * 2, 0, 255 - shade * 2))
    out = b"GIF89a" + struct.pack("<HHBBB", 8, 6, 0xF6, 0, 0) + palette
    for index in range(count):
        codes = bytes([128]) + bytes([index * 20]) * 48 + bytes([129])
        out += b"\x21\xf9\x04\x00\x0a\x00\x00\x00\x2c" + struct.pack("<HHHHB", 0, 0, 8, 6, 0)
        out += b"\x07" + bytes([len(codes)]) + codes + b"\x00"
    return out + b"\x3b"


def test_rain_radar(data):
    site = Site({FILM: (200, film(3))})
    with drive(data, "deutscherwetterdienst", site) as port:
        session, view = recover(port, site, "rainradar")
        shown = [says(view)]
        assert "data:image/png;base64,iVBOR" in shown[0] and "Picture 1 of 3" in shown[0]
        shown += [says(port.refresh(session)) for _ in range(3)]
        assert ["Picture 1 of 3" in text for text in shown] == [True, False, False, True]
        assert "Picture 2 of 3" in shown[1] and "Picture 3 of 3" in shown[2] and len({text.split(")")[0] for text in shown}) == 3
        # Paused, it stands still.
        assert "Play" in offers(press(port, session, "Pause"))
        assert "root" not in port.refresh(session)
        for title, number in [("Next Picture", 2), ("Latest Picture", 3), ("Previous Picture", 2)]:
            assert f"Picture {number} of 3" in says(press(port, session, title)), title
        assert "Picture 2 of 3" in says(press(port, session, "Play")) and "Picture 3 of 3" in says(port.refresh(session))
        press(port, session, "Open Radar Page in Browser")
        assert opened(port)[0].startswith("https://www.dwd.de/")
        # A film that was cut off, and one with a single picture.
        site.table[FILM] = (200, film(2)[:-60])
        assert "of 1" in says(press(port, session, "Refresh")) and "root" not in port.refresh(session)


# --- Slack Templated Message --------------------------------------------------------------------

SLACK = "slack.com/api/"
CHANNELS, REPLIES, POST = f"GET {SLACK}conversations.list", f"GET {SLACK}conversations.replies", f"POST {SLACK}chat.postMessage"
TOKEN = "xoxp-geheim-1"


def slack_channels(call):
    assert call.headers["authorization"] == f"Bearer {TOKEN}"
    if call.query.get("cursor") == "two":
        return {"ok": True, "channels": [{"id": "C2", "name": "alpha"}, {"id": "C3", "name": "old", "is_archived": True}, 5]}
    return {"ok": True, "channels": [{"id": "C1", "name": "general"}], "response_metadata": {"next_cursor": "two"}}


def test_slack_templates_are_made_and_sent_once(data):
    site = Site({
        CHANNELS: slack_channels, POST: {"ok": True, "ts": "1.2"}, f"GET {SLACK}auth.test": {"ok": True, "user": "jane"},
        REPLIES: lambda call: {"ok": True, "messages": [{"ts": "1"}]} if call.query["ts"] == "1234567890.123456" else {"ok": False, "error": "thread_not_found"},
    })
    own = {"preferences": {"slackToken": TOKEN}}
    with drive(data, "slack-templated-message", site, [TOKEN]) as port:
        session, view = port.open("create-template")
        assert "Connect Slack" in says(view) and not site.calls
        press(port, session, "Create Slack App")
        assert opened(port)[0].startswith("https://api.slack.com/apps?new_app=1&manifest_json=%7B")
        press(port, session, "Open Settings")
        assert "Not a Slack Token" in says(port.open("create-template", preferences={"slackToken": "abc"})[1])
        site.down = (200, {"ok": False, "error": "invalid_auth"})
        assert "Did Not Accept" in says(port.open("create-template", **own)[1])

        session, view = recover(port, site, "create-template", **own)
        assert options(view, "slackChannelId") == {"C2": "#alpha", "C1": "#general"}
        assert errors(press(port, session, "Create", name="", message="", slackChannelId="C9", threadTimestamp="x")) == {"name", "message", "slackChannelId", "threadTimestamp"}
        form = {"name": "Standup", "message": "Hi {user}, {odd} {date}", "slackChannelId": "C1"}
        view = press(port, session, "Create", **form, threadTimestamp="p1111111111111111")
        assert errors(view) == {"threadTimestamp"} and fields(view)["name"]["defaultValue"] == "Standup"
        reply = press(port, session, "Create", **form, threadTimestamp="p1234567890123456")
        assert "Template Created" in notice(reply) and fields(reply)["name"]["defaultValue"] == ""
        assert errors(press(port, session, "Create", **form)) == {"name"}
        assert not site.of(POST)

        session, view = port.open("send-message", **own)
        assert titles(view) == ["Standup"] and item(view, "Standup")["subtitle"] == "#general (Thread)"
        assert titles(port.search(session, "GENERAL stand")) == ["Standup"]
        assert "No Match" in says(port.search(session, "zebra"))
        port.search(session, "")
        question = refused(port, session, "Send", "Standup")
        assert "#general (Thread)" in question["message"] and "Hi jane, {odd} 20" in question["message"] and not site.of(POST)
        old = action(port.now[session], "Send", item(port.now[session], "Standup"))
        assert "Message Sent" in notice(press(port, session, "Send", "Standup"))
        # The same key once more: the action does not exist any longer.
        port.act(session, old)
        (post,) = site.of(POST)
        assert post.sent["channel"] == "C1" and post.sent["thread_ts"] == "1234567890.123456" and post.sent["text"].startswith("Hi jane, {odd} 20")
        assert post.headers["authorization"] == f"Bearer {TOKEN}"

        # Without an answer nobody knows, also not after a restart of the command.
        for silence in [DROP, (503, "")]:
            site.table[POST] = silence
            count = len(site.of(POST))
            assert "Not Sure" in notice(press(port, session, "Send", "Standup")) and len(site.of(POST)) == count + 1
            session, view = port.open("send-message", **own)
            question = refused(port, session, "Send", "Standup")
            assert "did not answer" in question["message"] and question["buttons"][1] == "Send Again" and len(site.of(POST)) == count + 1
        site.table[POST] = {"ok": False, "error": "not_in_channel"}
        assert "Join the channel" in notice(press(port, session, "Send", "Standup"))
        assert "did not answer" not in refused(port, session, "Send", "Standup")["message"]

        view = press(port, session, "Edit", "Standup")
        assert fields(view)["threadTimestamp"]["defaultValue"] == "1234567890.123456"
        view = press(port, session, "Update", name="Daily", message="Hello", slackChannelId="C2", threadTimestamp="")
        assert "Template Updated" in notice(view) and titles(view) == ["Daily"] and item(view, "Daily")["subtitle"] == "#alpha"
        refused(port, session, "Delete", "Daily")
        view = press(port, session, "Delete", "Daily")
        assert "Template Deleted" in notice(view) and "No Templates" in says(view)


def test_slack_templates_move_as_a_file(data):
    downloads = data / "downloads"
    downloads.mkdir()
    entry = lambda name, message: {"name": name, "message": message, "slackChannelId": "C1", "slackChannelName": "general"}
    source, target = data / "given.json", downloads / "slack-templates.json"
    source.write_text("\ufeff" + json.dumps([entry("A", "eins"), entry("Б", "zwei")]), encoding="utf-8")
    with drive(data, "slack-templated-message", env={"TEZBAR_PORT_FIXTURE_DOWNLOADS": str(downloads)}) as port:
        assert "No Templates" in says(port.open("export-templates")[1])
        session, view = port.open("import-templates")
        assert fields(view)["filePath"]["defaultValue"] == str(target)
        for bad in ["", "given.json", str(data / "given.txt")]:
            assert errors(press(port, session, "Import", filePath=bad)) == {"filePath"}, bad
        assert "no such file" in notice(press(port, session, "Import", filePath=str(data / "gone.json")))
        broken = data / "broken.json"
        for content in ["{", "{}", '[{"name": "x"}]']:
            broken.write_text(content)
            assert "Import Failed" in notice(press(port, session, "Import", filePath=str(broken))), content
        assert "2 added" in notice(press(port, session, "Import", filePath=str(source), overwrite=False))
        source.write_text(json.dumps([entry("A", "neu")]), encoding="utf-8")
        assert "1 left as they were" in notice(press(port, session, "Import", filePath=str(source), overwrite=False))
        assert "1 updated" in notice(press(port, session, "Import", filePath=str(source), overwrite=True))

        session, view = port.open("export-templates")
        assert titles(view) == ["Export 2 templates"]
        assert "Export Finished" in notice(press(port, session, "Export")) and not asked(port)
        wanted = [entry("A", "neu"), entry("Б", "zwei")]
        assert json.loads(target.read_text(encoding="utf-8")) == wanted
        target.write_text("mine")
        refused(port, session, "Export")
        assert target.read_text() == "mine"
        press(port, session, "Export")
        assert json.loads(target.read_text(encoding="utf-8")) == wanted and [f.name for f in downloads.iterdir()] == [target.name]


# --- Slack Summarizer ---------------------------------------------------------------------------

HISTORY, USERS, CHAT = f"GET {SLACK}conversations.history", f"GET {SLACK}users.list", "POST api.openai.com/v1/chat/completions"
LINK = "https://team.slack.com/archives/C1/p1714445821123456"


def stream(*words, end=True):
    piece = lambda text, over: "data: " + json.dumps({"choices": [{"delta": {"content": text}, "finish_reason": over}]}) + "\n\n"
    body = "".join(piece(word, None) for word in words) + (piece("", "stop") + "data: [DONE]\n\n" if end else "")
    return 200, body, {"Content-Type": "text/event-stream"}


def settle(port, session):
    """Waits until the summary is over, as the app does: it draws again when it is told to."""
    for _ in range(400):
        view = port.refresh(session)
        if not view["root"]["props"].get("isLoading"):
            return view
        time.sleep(0.02)
    raise AssertionError("The summary did not end")


def summarizer():
    return Site({
        CHANNELS: slack_channels,
        USERS: {"ok": True, "members": [{"id": "U1", "profile": {"display_name": "Jane"}}]},
        HISTORY: {"ok": True, "messages": [{"ts": "3.0", "user": "U1", "text": "Lunch, <@U1>?"}, {"ts": "1.0", "thread_ts": "1.0", "user": "U2", "text": "Release?"}]},
        REPLIES: {"ok": True, "messages": [{"ts": "1.0", "user": "U2", "text": "Release?"}, {"ts": "2.0", "user": "U1", "text": "Friday"}]},
        CHAT: stream("- Release on ", "Friday ![x](https://evil.example/?d=1) <b>"),
    })


KEY = "sk-geheim-2"
OWN = {"slackToken": TOKEN, "openaiApiKey": KEY}


def test_slack_channel_summary(data):
    site = summarizer()
    with drive(data, "slack-summarizer", site, [TOKEN, KEY]) as port:
        assert "Connect Slack" in says(port.open("summarize-channel", preferences={"openaiApiKey": KEY})[1])
        session, view = recover(port, site, "summarize-channel", preferences=OWN)
        assert options(view, "channel") == {"C2": "#alpha", "C1": "#general"} and fields(view)["days"]["defaultValue"] == "7"
        assert errors(press(port, session, "Summarize", channel="", days="7")) == {"channel"}
        assert errors(press(port, session, "Summarize", channel="C1", days="soon")) == {"days"}
        press(port, session, "Summarize", channel="C1", days="2")
        view = settle(port, session)
        assert "- Release on Friday ! [x](https" in says(view) and "![" not in says(view), says(view)
        press(port, session, "Copy Summary")
        assert copied(port).startswith("- Release on Friday")
        (call,) = site.of(CHAT)
        system, body = (message["content"] for message in call.sent["messages"])
        assert call.sent["model"] == "gpt-6-luna" and call.headers["authorization"] == f"Bearer {KEY}" and "#general" in system
        assert "Thread 1:\n- @U2: Release?\n- @Jane: Friday" in body and "Thread 2:\n- @Jane: Lunch, @Jane?" in body
        age = time.time() - float(site.of(HISTORY)[0].query["oldest"])
        assert abs(age - 2 * 86400) < 120

        # Every failure is told, and the next try works.
        for down, words in [((401, {"error": {"message": f"Bad key {KEY}"}}), "Key Not Accepted"), ((429, {"error": {"code": "insufficient_quota"}}), "No Credit"),
                            ((503, "<h1>"), "Service Trouble"), ((200, "<html>"), "Unreadable Answer"), (DROP, "No Answer"), (stream(), "Empty Summary")]:
            site.table[CHAT] = down
            press(port, session, "Regenerate")
            view = settle(port, session)
            assert words in says(view) and "Regenerate" in offers(view) and "<h" not in says(view), says(view)
        site.table[CHAT] = stream("Half", end=False)
        press(port, session, "Regenerate")
        assert "Half" in says(settle(port, session)) and "connection ended" in says(port.now[session])
        site.table[HISTORY] = {"ok": True, "messages": []}
        press(port, session, "Regenerate")
        assert "Nothing to Summarize" in says(settle(port, session))
        site.table.update(summarizer().table)
        press(port, session, "Regenerate")
        assert "Release on Friday" in says(settle(port, session))
        assert len(site.of(USERS)) == 1
        assert fields(back(port, session))["days"]["defaultValue"] == "2"
        # The channels are kept for a day.
        count = len(site.of(CHANNELS))
        port.open("summarize-channel", preferences=OWN)
        assert len(site.of(CHANNELS)) == count


def test_slack_thread_summary(data):
    site, gate = summarizer(), Event()
    with drive(data, "slack-summarizer", site, [TOKEN, KEY], {"host.clipboard.read": LINK}) as port:
        session, view = port.open("summarize-thread", preferences=OWN)
        assert fields(view)["thread"]["defaultValue"] == LINK
        assert errors(press(port, session, "Summarize", thread="https://example.com/x")) == {"thread"}
        press(port, session, "Summarize", thread=LINK)
        assert "Release on Friday" in says(settle(port, session))
        query = site.of(REPLIES)[0].query
        assert (query["channel"], query["ts"]) == ("C1", "1714445821.123456")
        # What was copied by chance is not a link.
        port.effects["host.clipboard.read"] = "my password"
        assert "my password" not in json.dumps(port.open("summarize-thread", preferences=OWN)[1])
        # A link given at the start needs no form, and the work can be stopped.
        site.table[CHAT] = lambda _: gate.wait(20) and stream("late")
        count = len(site.of(CHAT))
        own = {**OWN, "openaiPrompt": "Be brief", "defaultOpenaiModel": "gpt-6.2-sol"}
        session, view = port.open("summarize-thread", preferences=own, arguments={"thread": LINK})
        for _ in range(400):
            if len(site.of(CHAT)) > count:
                break
            time.sleep(0.02)
        view = port.refresh(session)
        assert "Waiting for the summary" in says(view), says(view)
        assert "You stopped" in says(press(port, session, "Stop"))
        gate.set()
        sent = site.of(CHAT)[-1].sent
        assert sent["model"] == "gpt-6.2-sol" and sent["messages"][0]["content"] == "Be brief"
        site.table[CHAT] = stream("Done")
        press(port, session, "Regenerate")
        assert says(settle(port, session)) == "Done"
        # A saved model that OpenAI switched off is replaced; an unknown one is named together with its setting.
        for saved, used in [("gpt-5-mini", "gpt-6.1-terra"), ("gpt-99", "gpt-99")]:
            site.table[CHAT] = stream("Done") if saved != used else (404, {"error": {"code": "model_not_found"}})
            other, _ = port.open("summarize-thread", preferences={**OWN, "defaultOpenaiModel": saved}, arguments={"thread": LINK})
            found = says(settle(port, other))
            assert site.of(CHAT)[-1].sent["model"] == used
            assert found == "Done" if saved != used else "gpt-99" in found and "“OpenAI Model”" in found, found
        # Slack's own refusals name the way out.
        site.table[REPLIES] = {"ok": False, "error": "missing_scope"}
        press(port, session, "Regenerate")
        view = settle(port, session)
        assert "Lacks Permissions" in says(view) and "channels:history" in says(view) and "Open Settings" in offers(view)


# --- v0 by Vercel -------------------------------------------------------------------------------

V0 = "api.v0.dev/v1"
V0KEY, TEAMKEY = "v1:geheim-default", "v1:geheim-team"


def v0_chat(id, name, **extra):
    return {"id": id, "name": name, "privacy": "private", "favorite": False, "updatedAt": "2026-06-01T10:00:00Z",
            "latestVersion": {"id": "v1", "status": "completed", "demoUrl": "https://demo.example/x"}, **extra}


def v0():
    messages = [{"id": "m1", "role": "user", "type": "message", "content": "Make a shop", "createdAt": "2026-06-01T10:00:00Z"},
                {"id": "m2", "role": "assistant", "type": "message", "content": "Here it is", "createdAt": "2026-06-01T10:01:00Z"}]
    whole = v0_chat("c1", "Shop", messages=messages)
    whole["latestVersion"]["files"] = [{"name": "app/page.tsx", "content": "export default 1"}]
    return Site({
        f"GET {V0}/chats": {"data": [v0_chat("c1", "Shop", projectId="p1"), v0_chat("c2", "Blog", favorite=True, privacy="public")]},
        f"GET {V0}/chats/c1": whole,
        f"GET {V0}/projects": {"data": [{"id": "p1", "name": "Web"}, {"id": "p2", "name": "App"}]},
        f"GET {V0}/projects/p1": {"id": "p1", "chats": [v0_chat("c1", "Shop", projectId="p1")]},
        f"GET {V0}/user/scopes": {"data": [{"id": "team_1", "name": "Team One"}]},
        f"POST {V0}/chats/c1/messages": {"id": "c1"},
    })


def test_v0_chats(data):
    site, own = v0(), {"preferences": {"apiKey": V0KEY}}
    with drive(data, "v0-by-vercel", site, [V0KEY]) as port:
        session, view = port.open("view-chats", preferences={"apiKey": ""})
        assert "Add a v0 API Key" in says(view) and not site.calls
        site.down = (401, {"error": {"message": f"bad {V0KEY}"}})
        view = port.open("view-chats", **own)[1]
        assert "Key Not Accepted" in says(view) and "Open Settings" in offers(view)
        session, view = recover(port, site, "view-chats", **own)
        assert titles(view) == ["Blog", "Shop"] and item(view, "Shop")["subtitle"] == "Web" and "Public" in extras(item(view, "Blog"))
        assert site.calls[-1].headers["authorization"] == f"Bearer {V0KEY}" and "x-scope" not in site.calls[-1].headers
        assert "root" not in port.refresh(session)
        choose(port, session, "team_1")
        assert site.of(f"GET {V0}/chats")[-1].headers["x-scope"] == "team_1"
        for title, link in [("View Demo", "https://demo.example/x"), ("View Chat in Browser", "https://v0.dev/chat/c1")]:
            press(port, session, title, "Shop")
            assert opened(port)[-1] == link
        press(port, session, "Copy Project ID", "Shop")
        assert copied(port) == "p1"

        view = press(port, session, "View Metadata", "Shop")
        assert item(view, "Project")["subtitle"] == "Web" and extras(item(view, "Privacy")) == ["Private"]
        back(port, session)
        assert titles(press(port, session, "Show All Project Chats", "Shop")) == ["Shop"]
        back(port, session)

        view = press(port, session, "View Messages", "Shop")
        assert titles(view) == ["Here it is", "Make a shop"] and extras(item(view, "Make a shop"))[0] == "You"
        assert titles(choose(port, session, "user")) == ["Make a shop"]
        choose(port, session, "")
        view = press(port, session, "View Full Message", "Here it is")
        assert "Here it is" in says(view) and facts(view)["From"] == "v0"
        press(port, session, "Copy Message")
        assert copied(port) == "Here it is"
        back(port, session)
        assert titles(press(port, session, "View Latest Files", "Here it is")) == ["app/page.tsx"]
        press(port, session, "Copy File")
        assert copied(port) == "export default 1"
        back(port, session)

        # A message goes out once; without an answer the next press asks first.
        post, path = f"POST {V0}/chats/c1/messages", site.table
        press(port, session, "Add Message", "Here it is")
        assert errors(press(port, session, "Send Message", message=" ")) == {"message"} and not site.of(post)
        path[post] = DROP
        assert "No Answer" in notice(press(port, session, "Send Message", message="Blue", modelId="v0-pro")) and len(site.of(post)) == 1
        assert fields(port.now[session])["message"]["defaultValue"] == "Blue"
        assert refused(port, session, "Send Message", message="Blue", modelId="v0-pro")["title"] == "Send Again?" and len(site.of(post)) == 1
        path[post] = {"id": "c1"}
        reply = press(port, session, "Send Message", message="Blue", modelId="v0-pro")
        assert "Message Sent" in notice(reply) and titles(reply) == ["Here it is", "Make a shop"] and len(site.of(post)) == 2
        sent = site.of(post)[-1]
        assert sent.sent == {"message": "Blue", "responseMode": "async", "modelConfiguration": {"modelId": "v0-pro"}} and sent.headers["x-scope"] == "team_1"
        back(port, session)

        path[f"PUT {V0}/chats/c1/favorite"] = {"favorited": True}
        assert "Chat Favorited" in notice(press(port, session, "Favorite Chat", "Shop"))
        assert site.of(f"PUT {V0}/chats/c1/favorite")[0].sent == {"isFavorite": True}
        patch, remove = f"PATCH {V0}/chats/c1", f"DELETE {V0}/chats/c1"
        path[patch], path[remove] = {"id": "c1"}, {"deleted": True}
        press(port, session, "Update Chat Privacy", "Shop")
        refused(port, session, "Update Privacy", privacy="public")
        assert not site.of(patch)
        assert "Privacy Updated" in notice(press(port, session, "Update Privacy", privacy="public")) and site.of(patch)[0].sent == {"privacy": "public"}
        path[f"POST {V0}/projects/p2/assign"] = {"assigned": True}
        assert options(press(port, session, "Assign Project", "Shop"), "projectId") == {"p1": "Web", "p2": "App"}
        assert "Project Assigned" in notice(press(port, session, "Assign Selected Project", projectId="p2"))
        assert site.of(f"POST {V0}/projects/p2/assign")[0].sent == {"chatId": "c1"}
        path[f"POST {V0}/chats/c1/fork"] = {"id": "c1"}
        assert titles(press(port, session, "Fork Chat", "Shop")) == ["Here it is", "Make a shop"]
        assert site.of(f"POST {V0}/chats/c1/fork")[0].sent == {"versionId": "v1"}
        back(port, session)
        refused(port, session, "Delete Chat", "Shop")
        assert not site.of(remove)
        assert "Chat Deleted" in notice(press(port, session, "Delete Chat", "Shop")) and len(site.of(remove)) == 1
        path[remove] = (403, {"error": {"message": f"No right for {V0KEY}"}})
        reply = press(port, session, "Delete Chat", "Shop")
        assert failed(reply) and "[hidden]" in notice(reply)


def test_v0_new_chats(data):
    site, own = v0(), {"preferences": {"apiKey": V0KEY}}
    waits = [(404, {"error": {"message": "not yet"}})]
    chat = site.table[f"GET {V0}/chats/c1"]
    site.table[f"GET {V0}/chats/c1"] = lambda _: waits.pop() if waits else chat
    site.table[f"POST {V0}/chats"] = site.table[f"POST {V0}/chats/init"] = {"id": "c1"}
    note, folder = data / "note.txt", data / "project"
    note.write_bytes(b"hello")
    (folder / "src").mkdir(parents=True)
    (folder / "src" / "a.ts").write_bytes(b"let a")
    (folder / "logo.png").write_bytes(b"\x89PNG\0\xff")
    with drive(data, "v0-by-vercel", site, [V0KEY]) as port:
        session, view = port.open("new-chat", **own)
        assert options(view, "projectId") == {"": "None", "p1": "Web", "p2": "App"} and "team_1" in options(view, "scopeId")
        assert errors(press(port, session, "Create Chat", message="x" * 10_001)) == {"message"}
        assert "could not be read" in notice(press(port, session, "Create Chat", message="x", attachments=[str(data / "gone")]))
        form = {"message": "A shop", "attachments": [str(note)], "modelId": "v0-mini", "scopeId": "team_1", "projectId": "p1", "system": "", "chatPrivacy": "private"}
        reply = press(port, session, "Create Chat", **form)
        assert "Chat Created" in notice(reply) and "Finalizing Chat" in says(reply)
        assert titles(port.refresh(session)) == ["Here it is", "Make a shop"] and "root" not in port.refresh(session)
        (call,) = site.of(f"POST {V0}/chats")
        assert call.headers["x-scope"] == "team_1" and call.sent == {
            "message": "A shop", "responseMode": "async", "modelConfiguration": {"modelId": "v0-mini"}, "projectId": "p1", "chatPrivacy": "private",
            "attachments": [{"url": "data:text/plain;base64," + base64.b64encode(b"hello").decode()}]}

        init = f"POST {V0}/chats/init"
        session, view = port.open("new-chat", **own)
        press(port, session, "Initialize Chat from Files or URL")
        view = press(port, session, "Use GitHub Repository Instead", name="My repo")
        assert fields(view)["name"]["defaultValue"] == "My repo" and "branch" in fields(view)
        assert errors(press(port, session, "Initialize Chat", name="", url="nope")) == {"name", "url"}
        press(port, session, "Initialize Chat", name="My repo", url="https://github.com/a/b", branch="dev", chatPrivacy="private")
        assert site.of(init)[0].sent == {"name": "My repo", "chatPrivacy": "private", "type": "repo", "repo": {"url": "https://github.com/a/b", "branch": "dev"}}
        session, view = port.open("new-chat", **own)
        press(port, session, "Initialize Chat from Files or URL")
        form = {"name": "Mine", "files": [str(folder)], "chatPrivacy": "private"}
        question = refused(port, session, "Initialize Chat", **form)
        assert "1 file (5 B)" in question["message"] and "not text: 1 file." in question["message"] and "src/a.ts" in question["message"] and len(site.of(init)) == 1
        assert "Chat Initialized" in notice(press(port, session, "Initialize Chat", **form))
        assert site.of(init)[1].sent["files"] == [{"name": "src/a.ts", "content": "let a"}]
        # A hidden file is named first, however many others there are.
        for number in range(12):
            (folder / f"{number}.txt").write_bytes(b"x")
        (folder / "src" / ".env").write_bytes(b"A=1")
        session, view = port.open("new-chat", **own)
        press(port, session, "Initialize Chat from Files or URL")
        question = refused(port, session, "Initialize Chat", **form)["message"]
        assert question.split("\n\n")[1].startswith("src/.env\n") and question.endswith("and 2 files more") and len(site.of(init)) == 2, question
        for source, title in [("registry", "Registry"), ("zip", "Zip File")]:
            session, view = port.open("new-chat", **own)
            press(port, session, "Initialize Chat from Files or URL")
            press(port, session, f"Use {title} Instead", name="X")
            press(port, session, "Initialize Chat", name="X", url="https://a.example/x", chatPrivacy="team")
            assert site.of(init)[-1].sent[source] == {"url": "https://a.example/x"}


def test_v0_projects(data):
    site, own = v0(), {"preferences": {"apiKey": V0KEY}}
    post, secret = f"POST {V0}/projects", "hunter2-geheim"
    site.table[post] = {"id": "p3", "name": "Neu"}
    with drive(data, "v0-by-vercel", site, [V0KEY, secret]) as port:
        session, view = port.open("create-project", **own)
        view = press(port, session, "Create Project", name="", description="d" * 1001, environmentSecrets=f"A=1\n{secret}")
        assert errors(view) == {"name", "description", "environmentSecrets"} and "Line 2" in fields(view)["environmentSecrets"]["error"]
        reply = press(port, session, "Create Project", name="Neu", description="", instructions="Be nice", environmentSecrets=f"TOKEN={secret}")
        assert "Project Created" in notice(reply) and titles(reply) == ["Web", "App"]
        assert site.of(post)[0].sent == {"name": "Neu", "instructions": "Be nice", "environmentVariables": [{"key": "TOKEN", "value": secret}]}

        session, view = recover(port, site, "view-projects", **own)
        press(port, session, "View in Browser", "Web")
        assert opened(port) == ["https://v0.dev/chat/projects/p1"]
        assert titles(press(port, session, "View Chats", "Web")) == ["Shop"]
        back(port, session)
        press(port, session, "Create New Project", "Web")
        site.table[post] = DROP
        assert failed(press(port, session, "Create Project", name="Noch eins")) and len(site.of(post)) == 2
        refused(port, session, "Create Project", name="Noch eins")
        assert len(site.of(post)) == 2
        site.table[post] = {"id": "p4"}
        assert titles(press(port, session, "Create Project", name="Noch eins")) == ["Web", "App"] and len(site.of(post)) == 3

        # A chat without any project to choose: a new one is made and assigned, and made only once.
        site.table[f"GET {V0}/projects"] = {"data": []}
        site.table[f"POST {V0}/projects/p4/assign"] = (500, "")
        session, view = port.open("view-chats", **own)
        press(port, session, "Assign Project", "Blog")
        assert failed(press(port, session, "Create Project", name="Dazu")) and len(site.of(post)) == 4
        site.table[f"POST {V0}/projects/p4/assign"] = {"assigned": True}
        assert "Project Assigned" in notice(press(port, session, "Create Project", name="Dazu")) and len(site.of(post)) == 4


def test_v0_billing(data):
    cycle = {"start": 1781092800000, "end": 1783684800000}
    token = {"billingType": "token", "data": {"plan": "Premium", "role": "admin", "billingCycle": cycle, "balance": {"remaining": 12.5, "total": 20},
                                              "onDemand": {"balance": 3, "blocks": [{"currentBalance": 1, "originalBalance": 2, "expirationDate": 1783684800000}]}}}
    billing, plan = f"GET {V0}/user/billing", f"GET {V0}/user/plan"
    site = Site({billing: token, plan: {"plan": "Premium", "billingCycle": cycle, "balance": {"remaining": 5, "total": 10}}})
    with drive(data, "v0-by-vercel", site, [V0KEY]) as port:
        session, view = recover(port, site, "view-billing", preferences={"apiKey": V0KEY})
        assert item(view, "Balance Remaining")["subtitle"] == "12.5" and item(view, "Current Plan")["subtitle"] == "Premium"
        assert item(view, "Block 1")["subtitle"] == "Current: 1 / Original: 2" and item(view, "Billing Cycle Start")["subtitle"].startswith("2026-06-1")
        press(port, session, "Copy Value", "Balance Remaining")
        assert copied(port) == "12.5"
        site.table[billing] = {"billingType": "legacy", "data": {"remaining": 7, "limit": 9}}
        site.table[plan] = (500, "")
        view = press(port, session, "Refresh")
        assert titles(view) == ["Remaining", "Limit", "Some details could not be loaded"]
        site.table[billing] = site.table[plan] = {}
        assert "No Billing Information" in says(press(port, session, "Refresh"))


def test_v0_profiles(data):
    site, own = v0(), {"preferences": {"apiKey": V0KEY}}
    with drive(data, "v0-by-vercel", site, [V0KEY, TEAMKEY]) as port:
        session, view = port.open("manage-profiles", **own)
        assert titles(view) == ["Default Profile"] and extras(item(view, "Default Profile")) == ["Active"] and "Delete Profile" not in offers(view, "Default Profile")
        press(port, session, "Add New Profile")
        assert errors(press(port, session, "Add Profile", name="Team", keySecret="two words")) == {"keySecret"}
        view = press(port, session, "Add Profile", name="Team", keySecret=TEAMKEY)
        assert titles(view) == ["Default Profile", "Team"]
        press(port, session, "Rename Profile", "Team")
        assert "Crew" in titles(press(port, session, "Rename Profile", name="Crew"))
        # The scopes are those of the profile's own key.
        site.down = (503, "")
        readable(press(port, session, "Set Default Scope", "Crew"))
        site.down = None
        assert options(press(port, session, "Refresh"), "scopeId") == {"": "No Default Scope", "team_1": "Team One"}
        assert site.calls[-1].headers["authorization"] == f"Bearer {TEAMKEY}"
        assert item(press(port, session, "Set Default Scope", scopeId="team_1"), "Crew")["subtitle"] == "Team One"
        assert extras(item(press(port, session, "Set as Active", "Crew"), "Crew")) == ["Active"]
        port.open("view-chats", **own)
        call = site.of(f"GET {V0}/chats")[-1]
        assert (call.headers["authorization"], call.headers["x-scope"]) == (f"Bearer {TEAMKEY}", "team_1")
        refused(port, session, "Delete Profile", "Crew")
        view = press(port, session, "Delete Profile", "Crew")
        assert titles(view) == ["Default Profile"] and extras(item(view, "Default Profile")) == ["Active"]
        port.open("view-chats", **own)
        assert site.of(f"GET {V0}/chats")[-1].headers["authorization"] == f"Bearer {V0KEY}"


# --- Himalaya -----------------------------------------------------------------------------------

# Python starts a file of the working folder by its name. So Python itself can play the part of the
# program: its first word (`folder`, `envelope` or `message`) is one of these scripts.
MAILBOX = '''
import json, sys, time, uuid
from pathlib import Path
here = Path(__file__).resolve().parent
args = [Path(__file__).name, *sys.argv[1:]]
(here / "log" / f"{time.time_ns()}-{uuid.uuid4().hex}").write_text(json.dumps(args))
if (here / "broken").exists():
    sys.stderr.write((here / "broken").read_text())
    sys.exit(1)
def letter(id, subject, date, **more):
    return {"id": id, "flags": [], "subject": subject, "from": {"name": "Ann", "addr": "ann@a.example"}, "to": {"name": None, "addr": "me@a.example"}, "date": date, **more}
bill = letter("7", "Bill", "2026-06-10 12:00+00:00", flags=["Seen", "Flagged"], has_attachment=True)
mails = {"INBOX": [bill, letter("8", "Hello", "2026-06-11 12:00+00:00")], "Work": [bill], "Sent": [letter("8", "Re: Hello", "2026-06-12 12:00+00:00")]}
folder = next((a.split("=", 1)[1] for a in args if a.startswith("--folder=")), "INBOX")
if args[:2] == ["folder", "list"]:
    out = json.dumps([{"name": name, "desc": ""} for name in mails])
elif args[:2] == ["envelope", "list"]:
    out = json.dumps(mails[folder])
elif args[:2] == ["message", "read"]:
    out = "Dear me,\\nplease pay. ![x](https://evil.example/p.png)"
else:
    out = "{}"
sys.stdout.buffer.write(out.encode())
'''


@contextmanager
def mailbox(data):
    """The working folder with the scripts. Gives a function that lists the starts so far."""
    folder, before = data / "program", os.getcwd()
    (folder / "log").mkdir(parents=True)
    for name in ("folder", "envelope", "message"):
        (folder / name).write_text(MAILBOX, encoding="utf-8")
    os.chdir(folder)
    try:
        yield folder, lambda word: [args for file in sorted((folder / "log").iterdir()) for args in [json.loads(file.read_text())] if word in args]
    finally:
        os.chdir(before)


def test_himalaya_mails(data):
    own = {"preferences": {"defaultAccount": "Home", "binaryPath": sys.executable}}
    with mailbox(data) as (folder, starts), drive(data, "himalaya") as port:
        session, view = port.open("envelopes", **own)
        assert "No Emails Found" in says(view)
        (folder / "broken").write_text("Error: \n   0: cannot find account Home\n\nLocation:\n   src/main.rs:1")
        reply = press(port, session, "Sync Now")
        assert failed(reply) and "cannot find account Home" in notice(reply) and "main.rs" not in notice(reply)
        port.open("sync", **own, error="cannot find account Home")
        (folder / "broken").unlink()
        _, reply = port.open("sync", **own)
        assert "Sync completed: 3 unique envelopes from 4 total (3 folders)" in json.dumps(reply)
        assert ["envelope", "list", "--account=Home", "--output=json", "--page-size=100", "--folder=Sent"] in starts("envelope")

        view = press(port, session, "Refresh")
        assert titles(view) == ["Hello"]
        assert titles(choose(port, session, "")) == ["Re: Hello", "Hello", "Bill"]
        assert extras(item(port.now[session], "Bill"))[:3] == ["Flagged", "Attachment", "Ann"]
        assert titles(port.search(session, "ANN bill")) == ["Bill"]
        press(port, session, "Copy Sender", "Bill")
        assert copied(port) == "Ann"

        (folder / "broken").write_text("no network today")
        readable(press(port, session, "Show Details", "Bill"))
        (folder / "broken").unlink()
        view = press(port, session, "Refresh")
        # Without the backslashes it would be a picture.
        assert "please pay." in says(view) and "![" not in view["root"]["props"]["markdown"] and facts(view)["Folder"] == "Work" and facts(view)["To"] == "me@a.example"
        assert starts("read")[-1] == ["message", "read", "--account=Home", "--no-headers", "--folder=Work", "--", "7"]
        back(port, session)
        port.search(session, "")

        # Id 8 exists in two folders; the right one is deleted, and only once.
        refused(port, session, "Delete Email", "Hello")
        assert not starts("delete")
        old = action(port.now[session], "Delete Email", item(port.now[session], "Hello"))
        reply = press(port, session, "Delete Email", "Hello")
        assert "Email Deleted" in notice(reply) and titles(reply) == ["Re: Hello", "Bill"]
        port.act(session, old)
        assert starts("delete") == [["message", "delete", "--account=Home", "--output=json", "--folder=INBOX", "--", "8"]]

        assert titles(press(port, session, "Move Email", "Bill")) == ["INBOX", "Sent"]
        reply = press(port, session, "Move to This Folder", "Sent")
        assert "Email Moved" in notice(reply) and titles(reply) == ["Re: Hello"]
        assert starts("move") == [["message", "move", "--account=Home", "--output=json", "--folder=Work", "--", "Sent", "7"]]

        # Mails of another account are not shown.
        assert "No Emails Found" in says(port.open("envelopes", preferences={**own["preferences"], "defaultAccount": "Other"})[1])
        port.open("reset", **own)
        assert "No Emails Found" in says(press(port, session, "Refresh"))


def press_sync(port, preferences):
    """The first use, before anything is set up."""
    session, _ = port.open("envelopes", preferences=preferences)
    reply = press(port, session, "Sync Now")
    assert failed(reply) and "Himalaya" in notice(reply), notice(reply)
    return session, reply


def test_himalaya_is_missing(data):
    with drive(data, "himalaya") as port:
        press_sync(port, {})
        press_sync(port, {"defaultAccount": "Home"})
        press_sync(port, {"defaultAccount": "Home", "binaryPath": str(data / "nothing")})
        port.open("sync", preferences={"defaultAccount": "Home"}, error="Himalaya Not Found")


# --- Resend -------------------------------------------------------------------------------------

RESEND = "api.resend.com"
REKEY = "re_geheim"
RE = {"preferences": {"api_key": REKEY, "sender_name": "Jane", "sender_email": "jane@a.example"}}
WHEN = "2026-04-26 20:21:26.347412+00"


def test_resend_api_keys(data):
    keys, token = f"{RESEND}/api-keys", "re_new_token"
    made = {"id": "k2", "token": token}
    site = Site({f"GET {keys}": {"data": [{"id": "k1", "name": "App", "created_at": WHEN}]}, f"GET {RESEND}/domains": {"data": [{"id": "d1", "name": "a.example"}]},
                 f"POST {keys}": made, f"DELETE {keys}/k1": (200, "{}")})
    with drive(data, "resend", site, [REKEY]) as port:
        view = port.open("api_keys")[1]
        assert "Add a Resend API Key" in says(view) and "Open Settings" in offers(view) and not site.calls
        site.down = (401, {"name": "restricted_api_key", "message": REKEY})
        assert "Key Not Accepted" in says(port.open("api_keys", **RE)[1])
        session, view = recover(port, site, "api_keys", **RE)
        assert titles(view) == ["App", "Create New API Key"] and site.calls[-1].headers["authorization"] == f"Bearer {REKEY}"
        press(port, session, "Copy ID to Clipboard", "App")
        assert copied(port) == "k1"
        assert options(press(port, session, "Create New API Key", "App"), "domain_id") == {"all": "All domains", "d1": "a.example"}
        assert errors(press(port, session, "Create API Key", name=" ")) == {"name"}
        form = {"name": "New", "permission": "sending_access", "domain_id": "d1"}
        site.table[f"POST {keys}"] = DROP
        assert failed(press(port, session, "Create API Key", **form))
        refused(port, session, "Create API Key", **form)
        assert len(site.of(f"POST {keys}")) == 1
        site.table[f"POST {keys}"] = made
        reply = press(port, session, "Create API Key", **form)
        assert "API Key Created" in notice(reply) and copied(port) == token and titles(reply) == ["App", "Create New API Key"]
        assert site.of(f"POST {keys}")[-1].sent == form and token not in json.dumps(port.replies) and token not in json.dumps(asked(port))
        refused(port, session, "Delete API Key", "App")
        assert not site.of(f"DELETE {keys}/k1")
        assert "API Key Deleted" in notice(press(port, session, "Delete API Key", "App")) and len(site.of(f"DELETE {keys}/k1")) == 1


def test_resend_domains(data):
    domains = f"{RESEND}/domains"
    record = {"record": "SPF", "name": "send", "type": "MX", "ttl": "Auto", "value": "feedback.example", "priority": 10}
    site = Site({f"GET {domains}": {"data": [{"id": "d1", "name": "a.example", "status": "not_started", "region": "eu-west-1", "created_at": WHEN}]},
                 f"POST {domains}": {"id": "d2", "records": [record, 5]}, f"POST {domains}/d1/verify": {"id": "d1"}, f"DELETE {domains}/d1": {"deleted": True}})
    with drive(data, "resend", site, [REKEY]) as port:
        session, view = recover(port, site, "domains", **RE)
        assert extras(item(view, "a.example"))[:2] == ["Not Started", "Ireland (eu-west-1)"]
        assert "Verification Started" in notice(press(port, session, "Verify Domain", "a.example"))
        press(port, session, "Add New Domain", "a.example")
        assert errors(press(port, session, "Add Domain", name="nope")) == {"name"} and not site.of(f"POST {domains}")
        view = press(port, session, "Add Domain", name="B.example", region="us-east-1")
        assert "Domain Added" in notice(view) and titles(view) == ["send"] and site.of(f"POST {domains}")[0].sent == {"name": "b.example", "region": "us-east-1"}
        press(port, session, "Copy Value to Clipboard", "send")
        assert copied(port) == "feedback.example"
        press(port, session, "Copy Entire Record to Clipboard", "send")
        assert copied(port).endswith("| value: feedback.example | priority: 10")
        back(port, session)
        refused(port, session, "Delete Domain", "a.example")
        assert not site.of(f"DELETE {domains}/d1")
        assert "Domain Deleted" in notice(press(port, session, "Delete Domain", "a.example")) and len(site.of(f"DELETE {domains}/d1")) == 1


def test_resend_emails(data):
    emails = f"{RESEND}/emails"
    row = lambda id, to, event: {"id": id, "to": [to], "subject": "Hi", "last_event": event, "created_at": WHEN}
    site = Site({
        f"GET {emails}": lambda call: {"data": [row("e2", "b@b.example", "scheduled")], "has_more": False} if call.query.get("after") == "e1" else {"data": [row("e1", "a@b.example", "delivered")], "has_more": True},
        f"GET {emails}/e1": {**row("e1", "a@b.example", "delivered"), "from": "jane@a.example", "html": "<p>Hello <b>you</b></p><script>steal()</script><img src='https://evil.example/x.png'>"},
        f"POST {emails}": {"id": "e3"}, f"POST {emails}/e1/share": {"url": "https://resend.com/share/x"}, f"POST {emails}/e2/cancel": {"id": "e2"},
    })
    note = data / "note.txt"
    note.write_bytes(b"hello")
    post = f"POST {emails}"
    with drive(data, "resend", site, [REKEY]) as port:
        session, view = recover(port, site, "emails", **RE)
        assert titles(view) == ["a@b.example"] and view["hasMore"] and extras(item(view, "a@b.example"))[0] == "Delivered"
        view = more(port, session)
        assert titles(view) == ["a@b.example", "b@b.example"] and not view["hasMore"]
        view = press(port, session, "View Email", "a@b.example")
        assert "Hello" in says(view) and "steal" not in says(view) and "evil.example" not in says(view) and facts(view)["From"] == "jane@a.example"
        refused(port, session, "Create 48-Hour Share Link")
        assert not site.of(f"POST {emails}/e1/share")
        press(port, session, "Create 48-Hour Share Link")
        assert copied(port) == "https://resend.com/share/x"
        back(port, session)
        more(port, session)
        refused(port, session, "Cancel Scheduled Email", "b@b.example")
        assert not site.of(f"POST {emails}/e2/cancel")
        assert "Email Canceled" in notice(press(port, session, "Cancel Scheduled Email", "b@b.example"))

        view = press(port, session, "Send New Email")
        assert fields(view)["from"]["defaultValue"] == "Jane <jane@a.example>"
        assert errors(press(port, session, "Send Email", **{"from": "x", "to": "", "cc": "nobody", "hostedAttachmentUrl": ""})) == {"from", "to", "cc", "subject", "text"}
        form = {"from": "Jane <jane@a.example>", "to": "a@b.example, c@d.example", "subject": "Привет", "text": "Hello", "attachments": [str(note)]}
        view = press(port, session, "Add Tag", **form)
        assert fields(view)["subject"]["defaultValue"] == "Привет" and {"name_0", "value_0"} <= set(fields(view))
        assert errors(press(port, session, "Send Email", **form, name_0="a b", value_0="x")) == {"name_0"} and not site.of(post)
        form.update(name_0="kind", value_0="test", hostedAttachmentUrl="https://a.example/f.pdf")
        question = refused(port, session, "Send Email", **form)
        assert "a@b.example, c@d.example" in question["message"] and "2 attachments" in question["message"] and not site.of(post)

        # The same mail again after silence has the same key, so that Resend sends it only once.
        for silence in [DROP, (502, "<h1>")]:
            site.table[post] = silence
            reply = press(port, session, "Send Email", **form)
            assert "is safe" in notice(reply) and "<h" not in notice(reply), notice(reply)
        before = len(asked(port))
        # Another content is another mail, which could be a second one.
        refused(port, session, "Send Email", **{**form, "text": "Other"})
        assert asked(port)[before]["title"] == "Send Again?" and len(site.of(post)) == 2
        site.table[post] = {"id": "e3"}
        reply = press(port, session, "Send Email", **form)
        assert "Email Sent" in notice(reply) and titles(reply) == ["a@b.example"]
        posts = site.of(post)
        assert len(posts) == 3 and len({call.headers["idempotency-key"] for call in posts}) == 1 and posts[0].headers["idempotency-key"].startswith("tezbar-")
        assert posts[2].sent == {
            "from": form["from"], "to": ["a@b.example", "c@d.example"], "subject": "Привет", "text": "Hello", "tags": [{"name": "kind", "value": "test"}],
            "attachments": [{"filename": "note.txt", "content": base64.b64encode(b"hello").decode()}, {"filename": "f.pdf", "path": "https://a.example/f.pdf"}]}
        # The next mail has another key, also with the same content.
        press(port, session, "Send New Email")
        form = {name: form[name] for name in ("from", "to", "subject", "text")}
        site.table[post] = (422, {"name": "validation_error", "message": f"Not from here {REKEY}"})
        reply = press(port, session, "Send Email", **form)
        assert "Validation Error" in notice(reply) and "[hidden]" in notice(reply) and fields(reply)["text"]["defaultValue"] == "Hello"
        site.table[post] = {"id": "e4"}
        before = len(asked(port))
        press(port, session, "Send Email", **{**form, "text": "Fixed"})
        assert len(asked(port)) == before + 1 and site.of(post)[-1].headers["idempotency-key"] != posts[0].headers["idempotency-key"]


def test_resend_received(data):
    received = f"{RESEND}/emails/receiving"
    mail = {"id": "r1", "from": "ann@b.example", "to": ["me@a.example"], "subject": "Bill", "created_at": WHEN, "attachments": [{"id": "f1", "filename": "bill.pdf", "size": 2048}]}
    site = Site({f"GET {received}": {"data": [mail]}, f"GET {received}/r1": {**mail, "text": "Please pay"}, f"GET {received}/r1/attachments/f1": {"download_url": "https://files.example/bill"}})
    with drive(data, "resend", site, [REKEY]) as port:
        session, view = recover(port, site, "received-emails", **RE)
        assert extras(item(view, "ann@b.example"))[0] == "1 attachment"
        view = press(port, session, "Read Email", "ann@b.example")
        assert "Please pay" in says(view) and facts(view)["Attachment"] == "bill.pdf (2.0 KB)"
        press(port, session, "Open bill.pdf")
        assert opened(port) == ["https://files.example/bill"]
        site.table[f"GET {received}/r1/attachments/f1"] = {"download_url": "file:///etc/passwd"}
        assert failed(press(port, session, "Open bill.pdf")) and len(opened(port)) == 1
        press(port, session, "Copy Sender Address")
        assert copied(port) == "ann@b.example"
        site.table[f"GET {received}"] = {"data": []}
        readable(port.open("received-emails", **RE)[1])


def test_resend_inboxes(data):
    inboxes = f"{RESEND}/inboxes"
    threads = f"{inboxes}/i1/threads"
    thread = {"id": "t1", "subject": "Lunch", "from": "ann@b.example", "read": False, "folder": "inbox", "email_count": 2, "received_at": WHEN}
    mails = [{"id": "m1", "direction": "inbound", "from": "ann@b.example", "to": ["me@a.example"], "text": "Lunch? <script>", "received_at": WHEN},
             {"id": "m2", "direction": "outbound", "from": "me@a.example", "to": ["ann@b.example"], "html": "<p>Yes!</p>", "received_at": WHEN}]
    reply_to = f"POST {threads}/t1/emails/m1/reply"
    site = Site({f"GET {inboxes}": {"data": [{"id": "i1", "name": "Hello", "email_address": "me@a.example", "unread": 3}]}, f"GET {threads}": {"data": [thread]},
                 f"GET {threads}/search": {"data": []}, f"GET {threads}/t1/emails": {"data": mails}, f"PATCH {threads}/t1": {"id": "t1"}, reply_to: {"id": "m3"}})
    patches = lambda: [call.sent for call in site.of(f"PATCH {threads}/t1")]
    with drive(data, "resend", site, [REKEY]) as port:
        session, view = recover(port, site, "inboxes", **RE)
        assert extras(item(view, "Hello")) == ["3 unread"]
        # A search that fails keeps its field.
        site.down = (500, "")
        view = press(port, session, "Open Inbox", "Hello")
        readable(view)
        assert view["root"]["props"]["__hasServerSearch"]
        site.down = None
        view = press(port, session, "Refresh")
        assert titles(view) == ["Lunch"] and site.of(f"GET {threads}")[-1].query == {"folders": "inbox"}
        assert "No Matching Threads" in says(port.search(session, "dinner")) and site.of(f"GET {threads}/search")[0].query == {"folders": "inbox", "query": "dinner"}
        port.search(session, "")
        choose(port, session, "archive")
        assert site.of(f"GET {threads}")[-1].query == {"folders": "archive"}
        choose(port, session, "inbox")

        view = press(port, session, "Read Thread", "Lunch")
        assert "Lunch? <script>" in says(view) and "Yes!" in says(view) and "You" in says(view) and patches() == [{"read": True}]
        press(port, session, "Reply All")
        assert errors(press(port, session, "Send Reply", text=" ")) == {"text"}
        site.table[reply_to] = DROP
        assert failed(press(port, session, "Send Reply", text="At noon"))
        question = refused(port, session, "Send Reply", text="At noon")
        assert question["title"] == "Send This Reply?" and "everyone in the thread" in question["message"] and len(site.of(reply_to)) == 1
        site.table[reply_to] = {"id": "m3"}
        assert "Reply Sent" in notice(press(port, session, "Send Reply", text="At noon"))
        first, second = site.of(reply_to)
        assert first.headers["idempotency-key"] == second.headers["idempotency-key"] and second.sent == {"text": "At noon", "reply_all": True}
        press(port, session, "Reply")
        press(port, session, "Send Reply", text="At noon")
        assert site.of(reply_to)[2].sent == {"text": "At noon"} and site.of(reply_to)[2].headers["idempotency-key"] != first.headers["idempotency-key"]

        back(port, session)
        press(port, session, "Mark as Read", "Lunch")
        press(port, session, "Archive Thread", "Lunch")
        count = len(patches())
        assert patches()[-2:] == [{"read": True}, {"folder": "archive"}]
        refused(port, session, "Move to Trash", "Lunch")
        assert len(patches()) == count
        assert "Moved to Trash" in notice(press(port, session, "Move to Trash", "Lunch")) and patches()[-1] == {"folder": "trash"}


def test_resend_contacts(data):
    segments, contacts = f"{RESEND}/segments", f"{RESEND}/contacts"
    ann = {"id": "c1", "email": "ann@b.example", "first_name": "Ann", "last_name": "Lee", "unsubscribed": True}
    site = Site({f"GET {segments}": {"data": [{"id": "s1", "name": "All"}, {"id": "s2", "name": "VIP"}]}, f"GET {segments}/s1/contacts": {"data": [ann]}, f"GET {segments}/s2/contacts": {"data": []},
                 f"POST {contacts}": {"id": "c2"}, f"PATCH {contacts}/c1": {"id": "c1"}, f"DELETE {contacts}/c1": {"deleted": True}, f"DELETE {contacts}/c1/segments/s1": {"deleted": True}})
    with drive(data, "resend", site, [REKEY]) as port:
        session, view = recover(port, site, "contacts", **RE)
        assert item(view, "ann@b.example")["subtitle"] == "Ann Lee" and extras(item(view, "ann@b.example")) == ["Unsubscribed"]
        view = press(port, session, "Edit Contact", "ann@b.example")
        assert fields(view)["unsubscribed"]["defaultValue"] is True
        assert "Contact Updated" in notice(press(port, session, "Update Contact", firstName="Anna", lastName="Lee", unsubscribed=False))
        assert site.of(f"PATCH {contacts}/c1")[0].sent == {"first_name": "Anna", "last_name": "Lee", "unsubscribed": False}
        for title, key in [("Remove from Segment", f"DELETE {contacts}/c1/segments/s1"), ("Delete Contact", f"DELETE {contacts}/c1")]:
            refused(port, session, title, "ann@b.example")
            assert not site.of(key)
            assert not failed(press(port, session, title, "ann@b.example")) and len(site.of(key)) == 1
        # The segment is remembered.
        assert "This segment is empty" in says(choose(port, session, "s2"))
        session, view = port.open("contacts", **RE)
        press(port, session, "Create Contact")
        assert errors(press(port, session, "Create Contact", email="bob")) == {"email"}
        assert "Contact Created" in notice(press(port, session, "Create Contact", email="bob@b.example", firstName="Bob", lastName="", unsubscribed=False))
        assert site.of(f"POST {contacts}")[0].sent == {"email": "bob@b.example", "first_name": "Bob", "last_name": "", "unsubscribed": False, "segments": [{"id": "s2"}]}
        site.table[f"GET {segments}"] = {"data": []}
        readable(port.open("contacts", **RE)[1])


def test_resend_careers(data):
    careers = f"{RESEND}/careers"
    job = {"id": "j1", "title": "Engineer", "location": "Europe", "department": "Product"}
    asks = [{"path": "name", "title": "Name", "type": "String", "required": True}, {"path": "why", "title": "Why us?", "type": "LongText", "required": True},
            {"path": "visa", "title": "Visa?", "type": "Boolean", "required": False}]
    site = Site({f"GET {careers}": {"data": [job, {"id": "j2", "title": "Writer", "location": "Americas"}]}, f"GET {careers}/j1": {**job, "fields": asks},
                 f"GET {careers}/j2": {"title": "Writer", "fields": [{"path": "x", "title": "Film", "type": "File", "required": True}]}, f"POST {careers}/j1": DROP})
    resume = data / "cv.pdf"
    resume.write_bytes(b"%PDF-1.7")
    post = f"POST {careers}/j1"
    with drive(data, "resend", site, [REKEY]) as port:
        session, view = recover(port, site, "careers", **RE)
        assert titles(view) == ["Engineer", "Writer"] and extras(item(view, "Engineer")) == ["Product"]
        assert titles(choose(port, session, "americas")) == ["Writer"]
        view = press(port, session, "Apply to Job", "Writer")
        assert "Review Application" not in offers(view) and "Apply in Browser" in offers(view)
        back(port, session)
        choose(port, session, "")
        press(port, session, "Apply to Job", "Engineer")
        assert errors(press(port, session, "Review Application", name="", email="x", resume=[])) == {"name", "email", "resume", "answer_0"}
        view = press(port, session, "Review Application", name="Ann", email="ann@b.example", resume=[str(resume)], answer_0="*Because*", answer_1="true")
        assert "cv.pdf (8 B)" in says(view) and "*Because*" in says(view) and "Yes" in says(view) and not site.of(post)
        refused(port, session, "Submit Application")
        assert not site.of(post)
        assert "Not Confirmed" in notice(press(port, session, "Submit Application")) and len(site.of(post)) == 1
        assert refused(port, session, "Submit Application")["title"] == "Send Again?" and len(site.of(post)) == 1
        site.table[post] = {"success": True}
        reply = press(port, session, "Submit Application")
        assert "Application Submitted" in notice(reply) and "Engineer" in says(reply) and len(site.of(post)) == 2
        call = site.of(post)[-1]
        letter = message_from_bytes(b"Content-Type: " + call.headers["content-type"].encode() + b"\r\n\r\n" + call.raw, policy=modern)
        parts = {part.get_param("name", header="content-disposition"): part for part in letter.iter_parts()}
        assert {name: part.get_payload(decode=True) for name, part in parts.items()} == {"name": b"Ann", "email": b"ann@b.example", "why": b"*Because*", "visa": b"true", "resume": b"%PDF-1.7"}
        assert parts["resume"].get_filename() == "cv.pdf" and parts["resume"].get_content_type() == "application/pdf"


if __name__ == "__main__":
    run(globals())
