# developer-tools-02

Nine tools for developers. All are meant for Windows and macOS; so far they were built and tested on Windows only.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| CyberChef | `search` and 61 commands that open one operation each | None; the address of an own CyberChef can be set | Opens the selected or copied text in CyberChef in the browser. The text is in the part of the link behind `#`, which browsers do not send. A text that makes the link longer than 4096 characters goes to the clipboard instead, and the message says so. |
| Text Shortcuts | `run-shortcut-now`, `shortcut-library`, `shortcut-library-menu-bar`, `create-shortcut` | None | 51 built-in shortcuts and own ones of up to 20 steps. JavaScript patterns run in an embedded QuickJS without files or network, with a time and memory limit. The menu shows at most 50 own shortcuts, because Tezbar limits the size of a menu. |
| Transform | 29 converters | None | One form that converts while you type, up to 1 MB. The parsers and writers are Rust; nothing is sent anywhere. |
| Hexlify | `hexlify`, `unhexlify` | None | Also reads `0x48`, `\x48`, `48:65` and line breaks. Text that is not hex is refused and the clipboard stays as it is. |
| Exif | `show-exif-data-for-image`, `show-exif-data-for-image-browser` | None | Takes an address or a path, else the copied file, address, path or picture. Shows EXIF, GPS and XMP, and links to three maps. |
| Skills | `search-skills`, `manage-skills`, `manage-plugins`, `inspect-agent-package` | Bun or Node.js; `claude` or `codex` for plugins. A GitHub token is optional | Installs and removes through `skills@latest`, after a question that names failed or missing security audits. A skill can be removed only if its files are still the ones that were downloaded. |
| Sesh | `cmd-connect`, `cmd-connect-window`, `cmd-search`, `cmd-connect-browser-worktree`, `cmd-connect-clipboard-worktree` | The `sesh` and `tmux` programs | On Windows it lists and connects, but does not bring a terminal to the front. |
| SVGR | `index` | None | SVG code to a React component, with the settings of SVGR. The reader, the optimiser and the writer are our own. |
| Quick LaTeX | `quick-latex` | None | Formulas are drawn by `latex.codecogs.com` and copied as PNG, GIF, SVG or PDF files. |

## Services

Checked with a few public requests on 24 December 2026.

- `skills.sh`, `raw.githubusercontent.com` and `latex.codecogs.com` answer.
- CodeCogs no longer makes EMF files: it answers with a web page that says "This link is no longer valid". The action was left out.

## Gaps

- **SVGR**: the optimiser removes what is not needed, but does not rewrite paths or shapes and does not shorten ids, so its output can be longer than that of SVGO. Of the SVGO settings it reads the names of the plugins, their overrides and `floatPrecision`; other parameters have no effect.
- **Exif**: IPTC and ICC data are not shown.
- **Skills**: on Windows a skill with executable scripts stays read-only, because Windows does not know which files are executable and the check against the download fails.
- **Sesh** was tested with a stand-in for `sesh` and `tmux`, not with real sessions. **Skills** was tested with stand-ins for `bunx`, `npx`, `claude` and `codex`; nothing real was installed.
- The macOS build, reading the tab of a real browser, a real copied file and the look of the screens in Tezbar were not checked.
