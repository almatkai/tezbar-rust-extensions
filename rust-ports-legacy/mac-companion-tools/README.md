# macOS companion tools for Tezbar beta.24

These Apple Silicon Rust process extensions preserve the 14 ordinary command IDs and modes, plus the original Store replacement IDs, icons, and attribution. [Source pins](source-pins.json)

| Queue row | Native entry points | Review scope |
| --- | --- | --- |
| 339 · Podcasts | Play, Pause, Toggle Play/Pause, Rewind, and Skip dispatch to Apple Podcasts using macOS Automation and Accessibility. Play and Pause inspect the menu state so they can leave the requested state alone. | Play and Pause require the English Controls menu. Rewind and Skip use Apple's keyboard shortcuts, so their durations follow Podcasts settings. macOS permission prompts, live playback, and focus restoration need interactive review. The pinned Raycast Play and Pause implementations both dispatch Toggle. [Apple Podcasts shortcuts](https://support.apple.com/en-bn/guide/podcasts/podcd31cff4/mac) |
| 293 · Granola | Import and search notes, attendees and companies using a personal Granola API key. Copy selected notes or paginated transcripts as Markdown. A local collection, a pasted-transcript draft, and the desktop Create Note handoff remain available. | [Granola setup, limits and current beta.24 verification](granola/README.md). |
| 350 · 1-Click Confetti | The command fires a native overlay on the display under the pointer. The menu-bar mode keeps a durable Tezbar tray item with Fire Confetti and Remove from Menu Bar. The sound preference defaults to on. | In beta.24, click the tray icon and then Fire Confetti. The overlay uses an AppKit panel and the Glass system sound. Overlay rendering and sound need interactive review. |

## Local Granola collection

Set **Local Collection Path** in Extension Settings to the absolute path of a regular JSON file. Open a command to load the file. Reopen the command after editing the file. The collection is read into the session and has a limit of 1 MiB and 500 meetings. The title is required. The other note fields are optional. Use Markdown for note content and plain text for transcripts.

```json
{
  "notes": [
    {
      "title": "Synthetic planning meeting",
      "date": "2026-11-18",
      "folders": ["Planning"],
      "attendees": [{"name": "Alex Chen", "company": "North Star"}],
      "markdown": "Agree on the fixture schedule.",
      "transcript": "Alex: Let's start on Monday."
    }
  ]
}
```

## Verification

[Granola row 293 verification](granola/README.md#verification) contains the current Granola package. The shared receipt below records the original companion-tools run.

[Beta.24 receipt](beta24-macos-import.json) · [Exact imported ZIPs](packages) · [Build logs and JSONL traces](verification)

The verifier uses the released beta.24 host pinned by SHA-256, Rust 1.98.1, the shared `/tmp/tezbar-300-cargo` target and lock, and locked offline single-job builds. It drives the fixture workers, the default-feature workers and the imported workers with real protocol 1 JSONL. It checks the package and installed executable hashes, identity, and command metadata.

The Podcasts fixture records all five native action dispatches. The production worker checks the unavailable-app and rejected-window-hide paths. The harness compiles the production AppleScript. Granola runs all seven commands in both builds using synthetic notes, a disposable JSON file and mocked clipboard, confirmation, and app handoff. Confetti checks default, disabled and restored sound preferences through synthetic bursts, plus menu publication, restoration and removal in both builds. Verification uses disposable profiles and synthetic desktop effects.

```sh
PYTHONDONTWRITEBYTECODE=1 python3 tests/verify_macos.py \
  /tmp/tezbar-wave1-google.88sjyz/Tezbar.app/Contents/MacOS/tezbar \
  --cargo /Users/me/.rustup/toolchains/1.98.1-aarch64-apple-darwin/bin/cargo
```
