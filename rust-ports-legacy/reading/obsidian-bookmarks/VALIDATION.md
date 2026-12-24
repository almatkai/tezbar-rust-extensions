# Obsidian Bookmarks validation

The executable fixture uses a disposable vault and synthetic desktop effects. It covers creating and editing Markdown bookmarks, searching by tag, refreshing after Clear Cache, opening a note URI, and copying a source URL. It also checks duplicate rejection, refusal to follow a symlinked save folder, rejection of stale edits, and preservation of the existing filename, read state, and custom frontmatter.

The Apple Silicon ZIP was imported into released Tezbar 0.3.0-beta.24 in a disposable profile. See [the receipt](beta24-macos-import.json) and [the fixture evidence](fixture-evidence.json).

This candidate covers the three commands with a subset of the upstream actions and filters. Raycast Browser Extension page capture, opening links specifically in the frontmost browser window, vault inspection, delete, favorite management, favicon rendering, and date and folder filters remain outside this implementation. Real browser focus, clipboard, and Obsidian launch behavior remain unverified.
