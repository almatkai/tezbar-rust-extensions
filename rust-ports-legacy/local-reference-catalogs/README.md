# Local reference catalogs for Tezbar beta.24

Git Commands searches the 234 pinned commands and Oh My Zsh aliases. It supports copy and paste, pinning, a recent list, and per-profile display preferences. Display settings use Tezbar’s extension preferences. The port ranks exact commands first and orders recent aliases by the time they were last used. Rust starts a fresh history and details setting. Raycast-specific shortcuts and the in-command preferences action are unavailable. [Git Store source](git-commands/upstream/package.json)

Claude Code Cheatsheet searches six sections of the pinned offline reference. It supports category selection, expanded examples, and separate copy and paste actions for usage and examples. Open **Show Details** through the action menu. Beta.24 reserves Enter in the launcher, so the upstream shortcut is unavailable. The catalog shows descriptions from the pinned snapshot. [Claude Code Store source](claude-code-cheatsheet/upstream/package.json)

Both ports passed the Windows x64 Rust tests, executable JSONL fixtures, and the released beta.24 importer. The fixtures simulated all clipboard effects. Live desktop behavior and Apple Silicon acceptance remain unverified. [Source pins](source-pins.json) · [Executable fixture](tests/check_protocol.py) · [Windows import receipt](beta24-windows-import.json)
