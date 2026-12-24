"""Protocol tests for the input-and-shell lane. Run through tools/verify.py.

The executables are built with the `fixture-network` feature: speech, terminal windows and the
keyboard are fakes that write to a log file (on macOS `say`, `osascript` and `open` are). Shell commands really run, in a temporary profile.
"""
import base64
import ctypes
import json
import os
from pathlib import Path
import sys
import time

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import FakeTools, MAC, Port, action, items, mac_only, nodes, run, titles, web, windows_only  # noqa: E402

BINS = sys.argv[1]
LEASE = {"host.background.retain": lambda p: {"retained": True, "key": p["key"]},
         "host.background.release": lambda p: {"retained": False, "key": p["key"]}}
HIDE = {"host.window.visibility": None}
COPY = {"host.clipboard.write": True}


def fake_env(data, **more):
    """A profile of its own: the real shell history and settings are out of reach."""
    home = data / "home"
    (home / "AppData/Roaming").mkdir(parents=True, exist_ok=True)
    return {"USERPROFILE": str(home), "HOME": str(home), "APPDATA": str(home / "AppData/Roaming"),
            "LOCALAPPDATA": str(home / "AppData/Local"),
            "PATH": str(home / "bin"),
            "PYTHONUTF8": "0", "TEZBAR_W13_FAKE_LOG": str(data / "effects.log"), **more}


def log(data):
    path = data / "effects.log"
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines()] if path.exists() else []


def called(port, method):
    return [params for name, params in port.calls if name == method]


def markdown(view):
    return view["root"]["props"]["markdown"]


def notice(view):
    return " ".join(e.get("title") or "" for e in view.get("effects", []))


def until(port, session, ready, seconds=60):
    """Refreshes as the app does until `ready(view)`; ignores 'unchanged'."""
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        view = port.refresh(session)
        if view.get("mode") == "view" and ready(view):
            return view
        time.sleep(0.1)
    raise AssertionError(f"Timed out; last answer {json.dumps(view, ensure_ascii=False)[:800]}")


def alive(pid):
    if MAC:
        try:
            os.kill(pid, 0)
            return True
        except ProcessLookupError:
            return False
    kernel = ctypes.windll.kernel32
    kernel.OpenProcess.restype = ctypes.c_void_p
    handle = kernel.OpenProcess(0x00100000, False, pid)
    if not handle:
        return False
    waiting = kernel.WaitForSingleObject(ctypes.c_void_p(handle), 0) == 0x102
    kernel.CloseHandle(ctypes.c_void_p(handle))
    return waiting


def gone(pids):
    for _ in range(600):
        if not any(alive(pid) for pid in pids):
            return True
        time.sleep(0.05)
    return False


def read_when_there(path):
    for _ in range(1200):
        if path.exists() and path.read_text().strip():
            return path.read_text().strip()
        time.sleep(0.05)
    raise AssertionError(f"{path.name} was not written")


def after(port, session, ready):
    """Background host requests are answered during a later request, so keep asking."""
    for _ in range(300):
        port.refresh(session)
        if ready():
            return
        time.sleep(0.1)
    raise AssertionError(f"Host calls so far: {port.calls}")


def script(data, name, text):
    path = data / name
    path.write_text(text, encoding="utf-8")
    return f'"{sys.executable}" "{path}"'


# Shell


def shell(data, effects=None, **more):
    return Port(BINS, LANE, "shell", data / "store", {**LEASE, **HIDE, **COPY, **(effects or {})}, env=fake_env(data, **more))


def test_shell_lists_typed_recent_and_history_and_runs_nothing_while_typing(data):
    history = data / "home" / (".zsh_history" if MAC else "AppData/Roaming/Microsoft/Windows/PowerShell/PSReadLine/ConsoleHost_history.txt")
    history.parent.mkdir(parents=True)
    history.write_text("git status\nGIT log\nпривет мир\ngit status\n", encoding="utf-8")
    with shell(data) as port:
        session, view = port.open("index")
        assert titles(view) == ["git status", "привет мир", "GIT log"], titles(view)
        marker = data / "ran.txt"
        typed = f'echo git> "{marker}"'
        view = port.search(session, typed)
        assert titles(view) == [typed], titles(view)
        view = port.search(session, "git")
        assert titles(view) == ["git", "git status", "GIT log"], titles(view)
        assert not marker.exists(), "typing must not run anything"
        view = port.search(session, "x" * 9000)
        port.act(session, action(view, "Execute"), error="at most 8000")
        view = port.search(session, "привет 🙂")
        port.act(session, action(view, "Copy Command", items(view)[0]))
        assert called(port, "host.clipboard.write") == [{"text": "привет 🙂"}], port.calls
        view = port.search(session, "")
        assert titles(view)[0] == "привет 🙂", titles(view)


@windows_only
def test_shell_runs_exactly_what_was_typed(data):
    with shell(data) as port:
        session, _ = port.open("index")
        view = port.search(session, 'echo "a  b" & echo 100% & cd & exit 3')
        execute = action(view, "Execute")
        view = port.act(session, execute)
        if view["refreshMs"]:
            view = until(port, session, lambda v: v["refreshMs"] is None)
        text = markdown(view)
        assert '"a  b"' in text and "100%" in text and str(data / "home") in text, text
        assert "exit code 3" in text, text
        again = port.act(session, execute)
        assert markdown(again) == text, "a second press must not run it again"
        view = again
        port.act(session, action(view, "Copy Output"))
        copied = called(port, "host.clipboard.write")[0]["text"]
        assert copied.splitlines()[0].rstrip() == '"a  b"' and "```" not in copied, copied
        view = port.act(session, view["root"]["props"]["backActionId"])
        # A title shows single spaces; the command behind it is kept as typed.
        recent = items(view)[-1]
        assert recent["title"] == 'echo "a b" & echo 100% & cd & exit 3', titles(view)
        port.act(session, action(view, "Copy Command", recent))
        assert called(port, "host.clipboard.write")[-1] == {"text": 'echo "a  b" & echo 100% & cd & exit 3'}, port.calls


def test_shell_runs_an_argument_and_edits_a_command(data):
    with shell(data) as port:
        session, view = port.open("index", arguments={"command": "echo ready"})
        if view["refreshMs"]:
            view = until(port, session, lambda v: v["refreshMs"] is None)
        assert "ready" in markdown(view) and "Finished" in markdown(view), markdown(view)
        assert "backActionId" not in view["root"]["props"], "nothing to go back to"
        port.dispose(session)

        session, view = port.open("index")
        view = port.act(session, action(view, "Edit Command"))
        field = items(view, "Form.TextField")[0]
        assert field["defaultValue"] == "echo ready", field
        port.act(session, action(view, "Execute"), command="  ", error="Type a command")
        view = port.act(session, action(view, "Execute"), command="echo changed")
        if view["refreshMs"]:
            view = until(port, session, lambda v: v["refreshMs"] is None)
        assert "changed" in markdown(view), markdown(view)


@windows_only
def test_shell_decodes_console_code_pages(data):
    # Escapes keep the bytes exact: code page 866, UTF-8, and UTF-16 as wsl.exe writes it.
    legacy = "Привет из консоли".encode("cp866")
    writer = script(data, "write.py", "import sys\nsys.stdout.buffer.write(bytes.fromhex(sys.argv[1]))\n")
    oem = ctypes.windll.kernel32.GetOEMCP()
    with shell(data) as port:
        for sent, expected in [("UTF-8: да 🙂\n".encode(), "UTF-8: да 🙂"),
                               ("Wide: да, ok\r\n".encode("utf-16-le"), "Wide: да, ok"),
                               *([(legacy + b"\r\n", "Привет из консоли")] if oem == 866 else [])]:
            session, view = port.open("index", arguments={"command": f"{writer} {sent.hex()}"})
            if view["refreshMs"]:
                view = until(port, session, lambda v: v["refreshMs"] is None)
            assert expected in markdown(view), markdown(view)
            port.dispose(session)
        # cmd itself writes the console code page.
        session, view = port.open("index", arguments={"command": "echo Проверка"})
        if view["refreshMs"]:
            view = until(port, session, lambda v: v["refreshMs"] is None)
        assert markdown(view).count("Проверка") == 2 or oem != 866, markdown(view)


def test_shell_bounds_long_output(data):
    noisy = script(data, "noisy.py", "for n in range(200000): print('line', n, '`' * 3)\n")
    with shell(data) as port:
        session, view = port.open("index", arguments={"command": noisy})
        view = until(port, session, lambda v: v["refreshMs"] is None, 60)
        text = markdown(view)
        assert "line 199999" in text and "Only the end" in text and len(text) < 60_000, len(text)
        assert "\n````" in text, "the block must survive backticks in the output"
        port.act(session, action(view, "Copy Output"))
        assert len(called(port, "host.clipboard.write")[0]["text"]) < 600_000


TREE = """import os, subprocess, sys, time
folder = sys.argv[1]
if len(sys.argv) == 2:
    child = subprocess.Popen([sys.executable, __file__, folder, 'child'])
    open(os.path.join(folder, 'pids.txt'), 'w').write(f'{os.getpid()} {child.pid}')
    print('started', flush=True)
time.sleep(180)
"""


def test_shell_stop_ends_the_whole_tree(data):
    command = f'{script(data, "tree.py", TREE)} "{data}"'
    with shell(data) as port:
        session, view = port.open("index", arguments={"command": command})
        pids = [int(p) for p in read_when_there(data / "pids.txt").split()]
        view = until(port, session, lambda v: "started" in markdown(v).split("\n\n", 1)[1])
        assert view["refreshMs"] and view["root"]["props"]["isLoading"] and all(map(alive, pids)), view
        port.refresh(session)  # The click crosses with a refresh.
        view = port.act(session, action(view, "Stop Command"))
        assert "Stopped" in markdown(view) and view["refreshMs"] is None, markdown(view)
        assert gone(pids), "the child of the command is still running"


def test_shell_closing_the_screen_ends_the_command(data):
    command = f'{script(data, "tree.py", TREE)} "{data}"'
    with shell(data) as port:
        session, _ = port.open("index", arguments={"command": command})
        pids = [int(p) for p in read_when_there(data / "pids.txt").split()]
        port.dispose(session)
        assert gone(pids)


def test_shell_keeps_started_programs_and_can_stop_them(data):
    program = script(data, "tree.py", TREE)
    with shell(data) as port:
        session, view = port.open("index", arguments={"command": f'nohup {program} "{data}" >/dev/null 2>&1 & echo left' if MAC else
                                                       f'start "" /b {program} "{data}" & echo left'})
        pids = [int(p) for p in read_when_there(data / "pids.txt").split()]
        if view["refreshMs"]:
            view = until(port, session, lambda v: v["refreshMs"] is None)
        assert "still running" in markdown(view) and "Finished" in markdown(view), markdown(view)
        assert all(map(alive, pids)) and called(port, "host.background.retain"), port.calls
        port.act(session, action(view, "Stop Remaining Programs"))
        assert gone(pids)
        after(port, session, lambda: called(port, "host.background.release"))


@windows_only
def test_shell_opens_the_chosen_terminal_once(data):
    typed = "Write-Host 'привет' \"& del *\""
    with shell(data) as port:
        prefs = {"arguments_terminal": True, "arguments_terminal_type": "Terminal"}
        session, view = port.open("index", arguments={"command": typed}, preferences=prefs)
        assert "PowerShell" in markdown(view), markdown(view)
        port.refresh(session)
        assert len(log(data)) == 1, log(data)
        line = log(data)[0]["line"]
        assert line.lower().split('"')[1].endswith("powershell.exe") and "-NoExit" in line, line
        assert base64.b64decode(line.split()[-1]).decode("utf-16-le") == typed, line
        assert port.calls[-1] == ("host.window.visibility", {"visible": False}), port.calls

        session, _ = port.open("index")
        view = port.search(session, 'echo "x y"')
        view = port.act(session, action(view, "Execute in Command Prompt"))
        assert log(data)[1]["line"].endswith('/d /s /k "echo "x y""'), log(data)[1]
        assert "Command Prompt" in notice(view), view
        port.act(session, action(view, "Execute in PowerShell 7"))
        # Windows sets ProgramFiles itself, so a real PowerShell 7 of this computer is found too.
        real = any(os.path.exists(rf"C:\Program Files\PowerShell\{folder}\pwsh.exe") for folder in ("7", "7-preview"))
        assert ("pwsh.exe" if real else "powershell.exe") in log(data)[2]["line"].lower(), log(data)[2]
    seven = data / "home/AppData/Local/Microsoft/WindowsApps"
    seven.mkdir(parents=True)
    (seven / "pwsh.exe").write_bytes(b"")
    with shell(data) as port:
        session, view = port.open("index")
        port.act(session, action(view, "Execute in PowerShell 7"))
        assert "pwsh.exe" in log(data)[3]["line"], log(data)[3]


@mac_only
def test_mac_shell_runs_exactly_what_was_typed(data):
    typed = 'echo "a  b" && echo 100% привет; pwd; exit 3'
    with shell(data, SHELL="/bin/zsh") as port:
        session, _ = port.open("index")
        view = port.search(session, typed)
        execute = action(view, "Execute")
        view = port.act(session, execute)
        if view["refreshMs"]:
            view = until(port, session, lambda v: v["refreshMs"] is None)
        text = markdown(view)
        assert "a  b\n" in text and "100% привет" in text and str(data / "home") in text and "exit code 3" in text, text
        view = port.act(session, execute)
        assert markdown(view) == text, "a second press must not run it again"
        port.act(session, action(view, "Copy Output"))
        assert called(port, "host.clipboard.write")[0]["text"].splitlines()[:2] == ["a  b", "100% привет"], port.calls
        port.dispose(session)
        # The user's own settings and aliases apply, as in a terminal window.
        (data / "home/.zshrc").write_text("alias greet='echo from-alias'\n")
        _, view = port.open("index", arguments={"command": "greet; locale charmap"})
        if view["refreshMs"]:
            view = until(port, session, lambda v: v["refreshMs"] is None)
        assert "from-alias" in markdown(view) and "UTF-8" in markdown(view), markdown(view)


@mac_only
def test_mac_shell_opens_the_chosen_terminal_once(data):
    typed, tools = "echo 'привет' \"& quit\"", FakeTools(data, osascript="")
    with shell(data, **tools.env) as port:
        prefs = {"arguments_terminal": True, "arguments_terminal_type": "Terminal"}
        session, view = port.open("index", arguments={"command": typed}, preferences=prefs)
        assert "Terminal" in markdown(view), markdown(view)
        port.refresh(session)
        [call] = tools.calls()
        assert call[:2] == ["osascript", "-e"] and call[3:] == ["--", typed] and "quit" not in call[2], call
        assert port.calls[-1] == ("host.window.visibility", {"visible": False}), port.calls
        tools.put("osascript", "sys.exit('Not authorized to send Apple events to Terminal. (-1743)')")
        session, _ = port.open("index")
        view = port.search(session, "ls")
        port.act(session, action(view, "Execute in Terminal"), error="Privacy & Security")


# Say


def say(data, effects=None, **more):
    return Port(BINS, LANE, "say", data / "store", {**LEASE, **HIDE, **(effects or {})}, env=fake_env(data, **more))


def spoken(data):
    return [line for line in log(data) if "say" in line]


@windows_only
def test_say_configuration_is_used_by_the_other_commands(data):
    with say(data, {"host.shell.open": True}) as port:
        session, view = port.open("configureSay")
        voice, rate = items(view, "Form.Dropdown")
        options = [n["props"]["value"] for n in nodes(view["root"]) if n["type"] == "Form.Dropdown.Item"]
        assert voice["value"] == rate["value"] == "System Settings", voice
        assert options[:3] == ["System Settings", "Auto Detect (Offline)", "Test David"], options
        view = port.act(session, voice["actionId"], value="Test Irina")
        assert items(view, "Form.Dropdown")[0]["value"] == "Test Irina" and "Saved" in notice(view), view
        view = port.act(session, items(view, "Form.Dropdown")[1]["actionId"], value="250")
        port.act(session, action(view, "Say Example"))
        assert spoken(data) == [{"say": "Hello! This is Test Irina.", "voice": "Test Irina", "rate": 250}], spoken(data)
        port.act(session, action(view, "Open Windows Speech Settings"))
        assert called(port, "host.shell.open") == [{"target": "ms-settings:speech"}], port.calls
        port.dispose(session)
        port.open("typeToSay", arguments={"content": "Проверка"})
        assert spoken(data)[-1] == {"say": "Проверка", "voice": "Test Irina", "rate": 250}, spoken(data)
    with say(data) as port:
        _, view = port.open("configureSay")
        assert items(view, "Form.Dropdown")[1]["value"] == "250", "settings survive a restart"


@windows_only
def test_say_matches_the_language_and_stops_on_blank_text(data):
    with say(data) as port:
        session, view = port.open("configureSay")
        port.act(session, items(view, "Form.Dropdown")[0]["actionId"], value="Auto Detect (Offline)")
        for text, voice in [("Добрый день, как ваши дела?", "Test Irina"),
                            ("Good morning, how are you today?", "Test David")]:
            _, reply = port.open("typeToSay", arguments={"content": text})
            assert reply["mode"] == "no-view" and spoken(data)[-1]["voice"] == voice, spoken(data)
        _, reply = port.open("typeToSay", arguments={"content": " "})
        assert reply["message"] == "Stopped" and spoken(data)[-1] == {"say": "stopped"}, spoken(data)


@windows_only
def test_say_text_form_offers_stop_while_speaking(data):
    with say(data) as port:
        session, view = port.open("textToSay")
        assert view["refreshMs"] is None
        port.act(session, action(view, "Say"), content=" ", error="Type some text")
        view = port.act(session, action(view, "Say"), content="первая\nстрока <b>")
        assert spoken(data)[-1]["say"] == "первая\nстрока <b>" and view["refreshMs"], view
        assert called(port, "host.background.retain") == [{"key": "speech", "durable": False}], port.calls
        port.refresh(session)  # The click crosses with a refresh.
        view = port.act(session, action(view, "Stop Saying"))
        assert spoken(data)[-1] == {"say": "stopped"} and view["refreshMs"] is None, view
        view = port.act(session, action(view, "Say"), content="short text")
        view = until(port, session, lambda v: v["refreshMs"] is None)
        action(view, "Say")
        # The lease has a name, so one release also covers repeated requests for it.
        after(port, session, lambda: port.calls[-1] == ("host.background.release", {"key": "speech"}))


@windows_only
def test_say_selected_text_and_stop_from_another_command(data):
    answers = ["Hello from the page", RuntimeError("No text is selected in the focused application"), RuntimeError("Nothing there")]
    with say(data, {"host.selection.read": lambda _: answers.pop(0)}) as port:
        port.open("selectedTextToSay")
        assert [name for name, _ in port.calls[:2]] == ["host.window.visibility", "host.selection.read"], port.calls
        assert spoken(data)[-1]["say"] == "Hello from the page", spoken(data)
        _, reply = port.open("stopRunningSay")
        assert reply["message"] == "Stopped" and spoken(data)[-1] == {"say": "stopped"}, reply
        _, reply = port.open("stopRunningSay")
        assert reply["message"] == "Nothing is being said", reply
        port.open("selectedTextToSay", error="No text is selected")
        assert "No text is selected" in spoken(data)[-1]["say"], spoken(data)
        session, view = port.open("configureSay")
        port.act(session, items(view, "Form.Checkbox")[0]["actionId"], value=True)
        count = len(spoken(data))
        port.open("selectedTextToSay", error="Nothing there")
        assert len(spoken(data)) == count, "it must stay silent"


@windows_only
def test_say_explains_missing_speech(data):
    with say(data, TEZBAR_W13_NO_SPEECH="1") as port:
        _, view = port.open("configureSay")
        assert "not available" in items(view, "Form.Description")[0]["text"], view
        action(view, "Try Again")
        port.open("typeToSay", arguments={"content": "hi"}, error="not available")


FAKE_SAY = """
import os, time
if sys.argv[1:] == ["-v", "?"]:
    sys.stdout.buffer.write("Milena              ru_RU    # Привет\\nBad News            en_US    # Hello\\nAlex                en_US    # Hello\\n".encode())
elif sys.argv[1:] == ["-a", "?"]:
    print("   42 Built-in Output")
else:
    text = sys.stdin.buffer.read().decode()
    with open(EFFECTS, "a") as log:
        log.write(json.dumps({"say": text, "args": sys.argv[1:], "pid": os.getpid()}) + "\\n")
    time.sleep(1 if text.startswith("short") else 60)
"""


@mac_only
def test_mac_say_uses_the_chosen_voice_and_stops(data):
    tools = FakeTools(data, say=FAKE_SAY.replace("EFFECTS", repr(str(data / "effects.log"))))

    def last(count):
        for _ in range(400):
            if len(spoken(data)) >= count:
                assert len(spoken(data)) == count, spoken(data)
                return spoken(data)[-1]
            time.sleep(0.05)
        raise AssertionError(f"Not said: {spoken(data)}")

    answers = ["Hello from the page", RuntimeError("No text is selected in the focused application"), RuntimeError("Nothing there")]
    with say(data, {"host.shell.open": True, "host.selection.read": lambda _: answers.pop(0)}, **tools.env) as port:
        session, view = port.open("configureSay")
        voice, rate, device = items(view, "Form.Dropdown")
        options = [n["props"]["value"] for n in nodes(view["root"]) if n["type"] == "Form.Dropdown.Item"]
        assert options[:5] == ["System Settings", "Auto Detect (Offline)", "Alex", "Bad News", "Milena"], options
        assert device["value"] == "System Settings" and "42" in options, options
        view = port.act(session, voice["actionId"], value="Bad News")
        view = port.act(session, items(view, "Form.Dropdown")[1]["actionId"], value="250")
        view = port.act(session, items(view, "Form.Dropdown")[2]["actionId"], value="42")
        port.act(session, action(view, "Say Example"))
        first = last(1)
        assert first["say"] == "Hello! This is Bad News.", first
        assert first["args"] == ["-f", "-", "-v", "Bad News", "-r", "250", "-a", "42"], first
        port.act(session, action(view, "Open System Settings"))
        assert called(port, "host.shell.open")[0]["target"].startswith("x-apple.systempreferences:"), port.calls
        port.act(session, items(view, "Form.Dropdown")[0]["actionId"], value="Auto Detect (Offline)")
        port.open("typeToSay", arguments={"content": "Добрый день, как ваши дела?"})
        second = last(2)
        assert "Milena" in second["args"] and gone([first["pid"]]) and alive(second["pid"]), spoken(data)
        assert port.open("typeToSay", arguments={"content": " "})[1]["message"] == "Stopped" and gone([second["pid"]])

        port.open("selectedTextToSay")
        assert last(3)["say"] == "Hello from the page"
        assert port.open("stopRunningSay")[1]["message"] == "Stopped" and gone([spoken(data)[-1]["pid"]])
        assert port.open("stopRunningSay")[1]["message"] == "Nothing is being said"
        port.open("selectedTextToSay", error="No text is selected")
        assert "No text is selected" in last(4)["say"]
        port.act(session, items(view, "Form.Checkbox")[0]["actionId"], value=True)
        port.open("selectedTextToSay", error="Nothing there")
        port.open("stopRunningSay")
        assert len(spoken(data)) == 4, "it must stay silent"

        session, view = port.open("textToSay")
        port.act(session, action(view, "Say"), content=" ", error="Type some text")
        view = port.act(session, action(view, "Say"), content="-o /tmp/первая\nстрока <b>")
        assert last(5)["say"] == "-o /tmp/первая\nстрока <b>" and view["refreshMs"], view
        view = port.act(session, action(view, "Stop Saying"))
        assert view["refreshMs"] is None and gone([spoken(data)[-1]["pid"]]), view
        view = port.act(session, action(view, "Say"), content="short text")
        view = until(port, session, lambda v: v["refreshMs"] is None)
        action(view, "Say")
        after(port, session, lambda: port.calls[-1] == ("host.background.release", {"key": "speech"}))
        port.open("typeToSay", arguments={"content": "The end of it"})
        pid = last(7)["pid"]
    assert gone([pid]), "speech ends with the extension"


@mac_only
def test_mac_say_explains_missing_speech(data):
    with say(data) as port:
        _, view = port.open("configureSay")
        assert "not available" in items(view, "Form.Description")[0]["text"], view
        action(view, "Try Again")
        port.open("typeToSay", arguments={"content": "hi"}, error="could not start")


# Typer


def test_typer_pastes_each_text(data):
    texts = {"command1": "me@example.com", "command2": "+7 700 000 00 00", "command3": "Привет 🙂\nвторая строка",
             "command4": " ", "command5": "x" * 50_000}
    with Port(BINS, LANE, "typer", data, {"host.clipboard.pasteText": {"ok": True}}) as port:
        for command, text in texts.items():
            _, reply = port.open(command, preferences={f"typer{command}": text})
            assert reply["mode"] == "no-view" and port.calls[-1] == ("host.clipboard.pasteText", {"text": text}), reply
            assert "me@example.com" not in reply["message"]
        assert len(port.calls) == 5


def test_typer_opens_settings_without_a_text(data):
    effects = {"host.settings.open": {"ok": True}, "host.clipboard.pasteText": RuntimeError("Clipboard is busy")}
    with Port(BINS, LANE, "typer", data, effects) as port:
        _, reply = port.open("command3")
        assert "Text 3" in reply["message"] and port.calls == [("host.settings.open", {"section": "extensions"})], reply
        port.open("command1", preferences={"typercommand1": "a"}, error="Clipboard is busy")


# Clean Keyboard: the keyboard is always the fake one here.


def keyboard(data, effects=None, **more):
    return Port(BINS, LANE, "clean-keyboard", data / "store", effects or {"host.window.suppressBlur": True},
                env=fake_env(data, TEZBAR_W13_FAKE_KEYS=str(data / "keys.txt"), **more))


def freed(data):
    for _ in range(600):
        found = [line["why"] for line in log(data) if line.get("keyboard") == "free"]
        if found:
            return found[-1]
        time.sleep(0.05)
    raise AssertionError(f"Still locked: {log(data)}")


@windows_only
def test_clean_keyboard_unlocks_with_the_mouse(data):
    with keyboard(data) as port:
        session, view = port.open("clean-keyboard")
        assert len(titles(view)) == 8 and log(data) == [], "it must ask first"
        minutes = next(i for i in items(view) if i["title"] == "5 minutes")
        view = port.act(session, action(view, "Lock Keyboard", minutes))
        assert log(data) == [{"keyboard": "locked"}] and "min" in markdown(view) and view["refreshMs"] == 1000, view
        assert port.calls == [("host.window.suppressBlur", {"suppress": True})], port.calls
        assert view["root"]["props"]["backActionId"]
        port.refresh(session)  # The click crosses with a refresh.
        view = port.act(session, action(view, "Unlock Keyboard"))
        assert freed(data) == "Requested" and len(titles(view)) == 8 and "unlocked" in notice(view), view
        after(port, session, lambda: port.calls[-1] == ("host.window.suppressBlur", {"suppress": False}))


@windows_only
def test_clean_keyboard_unlocks_by_itself_and_starts_from_the_preference(data):
    with keyboard(data) as port:
        started = time.monotonic()
        session, view = port.open("clean-keyboard", preferences={"defaultDuration": "15"})
        assert "Keyboard locked" in markdown(view), view
        view = until(port, session, lambda v: v["root"]["type"] == "List")
        assert freed(data) == "TimeUp" and 14 < time.monotonic() - started < 40, log(data)
        assert "unlocked" in notice(view), view


@windows_only
def test_clean_keyboard_unlocks_with_the_shortcut(data):
    with keyboard(data) as port:
        session, _ = port.open("clean-keyboard", preferences={"defaultDuration": "0"})
        (data / "keys.txt").write_text("down 65\nup 65\ndown 162\ndown 85\nup 85\nup 162\n")
        view = until(port, session, lambda v: v["root"]["type"] == "List")
        assert freed(data) == "Shortcut" and "unlocked" in notice(view), log(data)
        after(port, session, lambda: sum("key" in line for line in log(data)) == 6)
        swallowed = [line["swallowed"] for line in log(data) if "key" in line]
        assert swallowed == [True] * 5 + [False], log(data)


@windows_only
def test_clean_keyboard_unlocks_when_the_screen_closes(data):
    with keyboard(data) as port:
        session, _ = port.open("clean-keyboard", preferences={"defaultDuration": "86400"})
        port.open("clean-keyboard", preferences={"defaultDuration": "60"}, error="already locked")
        port.dispose(session)
        assert freed(data) == "Requested"


@windows_only
def test_clean_keyboard_unlocks_when_nobody_looks(data):
    with keyboard(data) as port:
        session, _ = port.open("clean-keyboard", preferences={"defaultDuration": "3600"})
        time.sleep(16)
        assert freed(data) == "ScreenGone", log(data)
        view = until(port, session, lambda v: v["root"]["type"] == "List")
        assert "hidden" in notice(view), view


@windows_only
def test_clean_keyboard_unlocks_at_shutdown(data):
    with keyboard(data) as port:
        port.open("clean-keyboard", preferences={"defaultDuration": "3600"})
    assert port.pipe.returncode == 0 and freed(data) == "Requested"


@windows_only
def test_clean_keyboard_unlocks_when_tezbar_is_gone(data):
    """Tezbar crashed: nobody asks for a shutdown, the pipe just closes."""
    with keyboard(data) as port:
        port.open("clean-keyboard", preferences={"defaultDuration": "0"})
        assert log(data) == [{"keyboard": "locked"}]
        port.pipe.stdin.close()
        # The hook belongs to the process, so the end of the process frees the keyboard.
        assert port.pipe.wait(timeout=10) is not None
        port.request = lambda *_: None
        port.pipe.returncode = 0


@windows_only
def test_clean_keyboard_unlocks_after_a_panic(data):
    with keyboard(data) as port:
        session, _ = port.open("clean-keyboard", preferences={"defaultDuration": "0"})
        (data / "keys.txt").write_text("panic\n")
        view = until(port, session, lambda v: v["root"]["type"] == "List")
        assert "stopped working" in notice(view), view
        after(port, session, lambda: port.calls[-1] == ("host.window.suppressBlur", {"suppress": False}))
        port.act(session, action(view, "Lock Keyboard"))
        assert [line["keyboard"] for line in log(data)] == ["locked", "locked"], "it must work again"


@windows_only
def test_clean_keyboard_ends_its_process_when_the_lock_hangs(data):
    with keyboard(data) as port:
        session, view = port.open("clean-keyboard", preferences={"defaultDuration": "0"})
        (data / "keys.txt").write_text("hang\n")
        time.sleep(1)
        assert port.pipe.poll() is None
        port.act(session, action(view, "Unlock Keyboard"))
        assert port.pipe.wait(timeout=30) == 1, "the watchdog must end the process"
        port.request = lambda *_: None
        port.pipe.returncode = 0


@windows_only
def test_clean_keyboard_refuses_without_its_safeguards(data):
    with keyboard(data, {"host.window.suppressBlur": RuntimeError("Window not found")}) as port:
        port.open("clean-keyboard", preferences={"defaultDuration": "15"}, error="was not locked")
        assert log(data) == [], log(data)
    with keyboard(data, TEZBAR_W13_NO_HOOK="1") as port:
        session, view = port.open("clean-keyboard")
        port.act(session, action(view, "Lock Keyboard"), error="did not allow")
        assert [p["suppress"] for p in called(port, "host.window.suppressBlur")] == [True, False], port.calls
        assert len(titles(port.act(session, "stale"))) == 8


# Secret Browser Commands


def source(extra=""):
    """The published file in small: 120 plain pages and one of each special kind."""
    plain = "".join(f'  {{ id: "p{n}", name: "Page {n}", path: "page-{n}", description: "Number {n}", '
                    f'supportedBrowsers: ALL }},\n' for n in range(120))
    return f'''const ALL = ["chrome", "edge"];
export const browserCommands: BrowserCommand[] = [
  {{ id: "flags", name: "Flags", path: "flags", supportedBrowsers: ALL,
     description: (preferredBrowser: {{ title: string }}) => `Switches of ${{preferredBrowser.title}} *now*.` }},
  {{ id: "crash", name: "Crash", path: "crash", description: "Boom", isDebugCommand: true, supportedBrowsers: ALL }},
  {{ id: "compose", name: "Compose", path: "chrome-untrusted://compose", description: "Isolated",
     isUntrusted: true, notDirectlyReachable: true, supportedBrowsers: ["chrome"] }},
  {{ id: "old", name: "Old", path: "old", description: "Gone", isDeprecated: true, deprecationNote: "Moved.",
     supportedBrowsers: ALL }},
  {{ id: "panel", name: "Panel", path: "panel", description: "Inside", notDirectlyReachable: true, supportedBrowsers: ALL }},
  {{ id: "mac", name: "Mac page", path: "mac", description: "x", platforms: ["linux"], supportedBrowsers: ALL }},
{plain}{extra}];
'''


def test_secret_browser_commands_searches_and_copies(data):
    with web(lambda *_: (200, source())) as (origin, seen):
        with Port(BINS, LANE, "secret-browser-commands", data, COPY, origin) as port:
            session, view = port.open("listCommands")
            assert titles(view)[0] == "Flags" and len(titles(view)) == 100 and view["root"]["props"]["__hasMore"]
            assert seen[0][1] == "raw.githubusercontent.com" and seen[0][2].endswith("/src/data/paths.ts"), seen
            detail = next(n for n in nodes(view["root"]) if n["type"] == "List.Item.Detail")
            assert "Switches of Google Chrome \\*now\\*" in detail["props"]["markdown"], detail
            port.act(session, action(view, "Copy URL", items(view)[0]))
            assert port.calls == [("host.clipboard.write", {"text": "chrome://flags"})], port.calls
            view = port.request("session.call", sessionId=session, operation="extension:load-more", payload={})
            assert len(titles(view)) == 122 and not view["root"]["props"]["__hasMore"], len(titles(view))
            assert not {"Crash", "Compose", "Old", "Mac page"} & set(titles(view))
            view = port.search(session, "PAGE-11")
            assert titles(view) == ["Page 11"] + [f"Page {n}" for n in range(110, 120)], titles(view)
            view = port.search(session, "crash")
            empty = items(view, "List.EmptyView")[0]
            assert "1 matching commands are hidden: crash commands" in empty["description"], empty
            view = port.search(session, "привет 🙂" * 500)
            assert "Nothing in Google Chrome" in items(view, "List.EmptyView")[0]["description"]
        assert len(seen) == 1, "one download is enough"


@mac_only
def test_mac_secret_browser_commands_opens_pages(data):
    tools, answers = FakeTools(data, open=""), [{"response": 0}, {"response": 1}]
    effects = {**COPY, "host.dialog.confirm": lambda _: answers.pop(0)}
    with web(lambda *_: (200, source())) as (origin, _):
        with Port(BINS, LANE, "secret-browser-commands", data, effects, origin, env=tools.env) as port:
            session, view = port.open("listCommands", preferences={"hideDebugUrls": False})
            port.act(session, action(view, "Open in Google Chrome", items(view)[0]))
            assert tools.calls() == [["open", "-a", "Google Chrome", "chrome://flags"]] and port.calls == [], tools.calls()
            crash = action(view, "Open in Google Chrome", next(i for i in items(view) if i["title"] == "Crash"))
            assert port.act(session, crash)["mode"] == "unchanged" and len(tools.calls()) == 1
            port.act(session, crash)
            assert tools.calls()[-1][-1] == "chrome://crash", tools.calls()
            tools.put("open", "sys.exit(1)")
            port.act(session, action(view, "Open in Google Chrome", items(view)[0]), error="could not be opened")


def test_secret_browser_commands_remembers_choices(data):
    shown = {"hideDebugUrls": False, "hideUntrustedUrls": False, "hideDeprecatedUrls": False}
    with web(lambda *_: (200, source())) as (origin, seen):
        with Port(BINS, LANE, "secret-browser-commands", data, COPY, origin) as port:
            session, view = port.open("listCommands", preferences=shown)
            compose = next(i for i in items(view) if i["title"] == "Compose")
            port.act(session, action(view, "Copy URL", compose))
            assert port.calls[-1][1] == {"text": "chrome-untrusted://compose"}, port.calls
            view = port.act(session, action(view, "Star", next(i for i in items(view) if i["title"] == "Old")))
            assert titles(view)[:2] == ["Flags", "Old"], titles(view)[:3]
            view = port.act(session, action(view, "Hide Unusable Commands"))
            assert not {"Panel", "Compose"} & set(titles(view)), titles(view)[:8]
            view = port.act(session, action(view, "Hide Details"))
            assert not view["root"]["props"]["isShowingDetail"] and not items(view, "List.Item.Detail")
            browser = view["root"]["props"]["searchBarAccessory"]["props"]["actionId"]
            view = port.act(session, browser, value="edge")
            port.act(session, action(view, "Copy URL", items(view)[0]))
            assert port.calls[-1][1] == {"text": "edge://flags"}, port.calls
        with Port(BINS, LANE, "secret-browser-commands", data, COPY, origin) as port:
            _, view = port.open("listCommands", preferences=shown)
            assert view["root"]["props"]["searchBarAccessory"]["props"]["value"] == "edge"
            assert titles(view)[:2] == ["Flags", "Old"] and "Panel" not in titles(view), titles(view)[:4]
        assert len(seen) == 1, "the kept list is used after a restart"


def test_secret_browser_commands_recovers_after_failure(data):
    answers = [(503, "down"), (200, "<html>"), (404, "moved"), (429, ""), (404, "moved"), (200, source())]
    with web(lambda *_: answers.pop(0)) as (origin, seen):
        with Port(BINS, LANE, "secret-browser-commands", data, COPY, origin) as port:
            session, view = port.open("listCommands")
            problem = items(view, "List.Section")[0]["title"]
            assert "Common pages only" in problem and "503" in problem and "Settings" in titles(view), problem
            view = port.act(session, action(view, "Refresh Command List"))
            assert "moved or changed" in items(view, "List.Section")[0]["title"], items(view, "List.Section")
            view = port.act(session, action(view, "Refresh Command List"))
            assert "rate limiting" in items(view, "List.Section")[0]["title"], items(view, "List.Section")
            view = port.act(session, action(view, "Refresh Command List"))
            assert items(view, "List.Section")[0]["title"] == "Pages of Google Chrome" and "Page 7" in titles(view)
        assert not answers, seen


if __name__ == "__main__":
    run(globals())
