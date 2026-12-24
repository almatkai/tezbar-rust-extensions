# Terminal utilities for Tezbar beta.24

Four macOS process packages share this Rust workspace. Each subdirectory contains its package manifest and resources. Build output is named for the package slug: terminal, iterm, ghostty, and terminalfinder. The source pins record the exact Raycast Store IDs, commit hashes, paths, and SHA-256 digests of the upstream manifests. The ports preserve all 45 ordinary command IDs and modes, including Terminal's upstream spelling of new-termninal-window.

## Desktop requirements

- **Terminal** uses macOS Terminal. Opening a tab uses Terminal's Command-T shortcut through System Events.
- **iTerm** uses iTerm2's AppleScript dictionary for ordinary windows, tabs, profiles, and splits. Switching and moving sessions and switching color presets use the bundled Contents/Resources/utilities/it2api. Directory-aware tabs, windows, splits, and Edit in iTerm require Python 3 with the iterm2 module and **Enable Python API** under iTerm2 Settings → General → Magic. Edit in iTerm uses the editor environment visible to the new session, with vi as a fallback. See [iTerm2 utilities](https://iterm2.com/documentation-utilities.html#it2api) and the [Python API for windows](https://iterm2.com/python-api/window.html).
- **Ghostty** uses the macOS scripting dictionary introduced in Ghostty 1.3. Use Ghostty 1.4 or newer for complete surface search, liveness filtering, and renaming. Keep macos-applescript enabled. Launch configuration commands are explicit YAML pane input and run when the user chooses Run. Working directories are separate values in Ghostty's surface configuration. See [Ghostty AppleScript](https://ghostty.org/docs/features/applescript) and [Ghostty 1.4 release notes](https://ghostty.org/docs/install/release-notes/1-4-0).
- **Terminal Finder** requires the selected terminal app. cmux needs a build containing its bundled CLI and local access in Settings → Automation → Socket Mode. Tern needs a build whose bundled CLI provides ls --json and returns focused blocks. Where a terminal exposes no working-directory query used by the upstream command, Terminal Finder sends the fixed local open command to that terminal.
- macOS may prompt for Automation access to Terminal, iTerm, Ghostty, Finder, Path Finder, or System Events. System Events keystrokes, iTerm's Move Session menu, and Ghostty's optional pointer movement need Accessibility access. iTerm's Move Session menu automation uses its English menu labels.

The beta.24 host supplies file selection, clipboard access, app lookup, and opening through an app. Process arguments carry directory paths directly. The ports use native surface/profile working-directory fields or Launch Services for path-bearing operations.

## Parity limits

- Terminal Finder opens directories with Terminal via Launch Services, which controls whether a new tab or a new window appears. Ghostty-to-Finder reads the active surface directory directly.
- iTerm project search shows directory names and paths. Branch and tag badges, the separate session window filter, and Raycast AI tool registrations are outside this port.
- Ghostty's config view supports reading, adding, editing, and copying options in the upstream config file. It uses text fields and omits the upstream color swatches. The workspaces directory and editor preferences use text fields. Path Finder lookup depends on macOS reporting it as the active app.
- Live terminal behavior and permission prompts require desktop verification. Package import and Store publication are owned by the parent task.

## Verification

Run cargo test --locked -j1 and cargo build --locked -j1 from this directory, then run python tests/protocol.py with the build output directory, for example target/debug. The Rust tests exercise synthetic terminal and filesystem fixtures. The protocol test uses a mock host and temporary storage. The macOS AppleScript argument test runs a script that returns its argument without interacting with any app. Windows builds exercise the shared fixture logic and verify that all ordinary macOS commands reject execution on Windows.

