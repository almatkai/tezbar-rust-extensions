# input-and-shell

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| shell | `index` | None | Runs the typed text with `cmd` only when Execute is pressed. Stop Command, closing the screen or a one-hour limit ends every process it started. The last 256 KB of output are kept. UTF-8, UTF-16 and the console code pages are recognised. |
| say | `configureSay`, `selectedTextToSay`, `stopRunningSay`, `textToSay`, `typeToSay` | None | Uses the Windows speech voices. The voice can follow the language of the text; the detection works offline. |
| typer | `command1` to `command5` | The text for each command, in its settings | An empty text opens the settings and pastes nothing. |
| clean-keyboard | `clean-keyboard` | None | Windows only. Unlocks with the mouse, Ctrl+U or when the time is up. |
| secret-browser-commands | `listCommands` | None | The page list is downloaded from the public Raycast repository and kept for a week. Without a network, 28 common pages are shown with the reason. |

## How the keyboard lock ends

A lock needs the host to keep the window open, a working keyboard hook and a running watchdog.
If one of them is missing, nothing is locked. It ends at the first of these:

- Unlock Keyboard, clicked with the mouse, or Ctrl+U
- the chosen time, 24 hours at the most (also for "Until I unlock it")
- 15 seconds without a sign of the screen, for example when it is hidden
- the screen closes, the extension stops, or its code panics

If the hook does not end in time, the watchdog ends the process, and Windows removes the hook with
it. Ctrl+Alt+Del is handled by Windows before any hook and always works.

## What the tests replace

With the `fixture-network` feature, speech, terminal windows and the keyboard are fakes that write
to a log file. They read `TEZBAR_W13_*` variables; builds without the feature contain neither the
fakes nor these names. Shell commands in the tests are real, in a temporary user profile. Two unit
tests use the real system without a visible or audible effect: the speech engine speaks into
memory, and a hidden `cmd` is started under Explorer.

Each way to end a lock has a protocol test: the mouse (also when the click crosses with a refresh),
Ctrl+U, the time limit, a hidden screen, a closed screen, shutdown, Tezbar disappearing, a panic and
a hook thread that hangs. The production hook callback is tested by calling it directly, and the
production last resort by letting it end a child process.

## Gaps

- **Real keyboard hook:** the production hook was never installed in Windows, because tests must not
  lock the keyboard. Try a 15-second lock by hand before a release.
- **Windows of administrator programs:** Windows does not let a normal program block keys there, so
  they can still receive keys during a lock.
- **Clean Keyboard on macOS** is not ported. `lockMouse` and `lockFnKeys` have no effect on Windows.
- **Not checked by eye or ear:** audible speech, real terminal windows and the screens in the
  running app.
- **macOS:** the code for shell, say, typer and secret-browser-commands was not built or run there.
  Siri voices are not listed.
- **Shell, Edit Command** opens a form, because the host cannot fill the search bar.
- **Shell, started programs:** a program that a command leaves running ends when Tezbar quits.
  Programs opened in a terminal window do not.
- **Shell, text encoding:** a short text in a Western code page can fit both the console and the
  Windows code page. The console one is then used.
- **Say:** language detection through Raycast AI is replaced by the offline one. The output device
  cannot be chosen on Windows.
- **Typer:** the launcher cannot show the saved text as a subtitle; the host has no call for it.
- **Secret Browser Commands:** Windows browsers refuse internal addresses from other programs, so
  the address is copied there. "Open in" exists on macOS only.
