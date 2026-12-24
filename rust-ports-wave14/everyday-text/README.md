# everyday-text

Ten small tools for text, links, numbers and files. None of them calls a web service itself.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| Comma Separator | `comma-separator` | None | Seven separators or your own, optional quotes. |
| Wrap Text | `wrap_brackets`, `wrap_single_quotes`, `wrap_double_quotes`, `wrap_curly`, `wrap_parentheses`, `wrap_custom` | None | Reads the selection, pastes the wrapped text and puts copied text or a copied picture back on the clipboard. |
| Reading Time | `clipboard-reading-time` | None | The speed is a preference. |
| Link Transformer | `list-links`, `list-actions`, `add-link` | None | On first use it copies the data of the Raycast extension from `~/raycast-link-transformer-data.json` and leaves that file alone. Actions run in an embedded QuickJS with a limit of 2 seconds and 64 MB, without files or network. An action that fails opens nothing; upstream opened the original link. |
| Chinese Character Converter | `chconvert` | None | Uses the OpenCC tables in the `ferrous-opencc` crate. Converts away from the script most of the text is in, and leaves the clipboard alone if nothing changes. |
| Rule of Three | `index` | None | Updates X while you type. |
| Math Functions | `math-functions`, `toggle-degree-radian-mode` | None | `^` means power, like `**`; upstream treated it as the bitwise XOR of JavaScript. |
| Convt | `convt` | The Convt app, which needs a trial or a licence | Finds the installed program or uses the path in the settings. Cancelling or closing the command ends Convt and everything it started. |
| Paste Safely | `configure`, `paste` | None | Asks whenever the app or the page is not known for certain, or the settings cannot be read. `www.` is ignored when websites are compared. |
| Minecraft Color Codes | `index` | None | The chosen prefix is remembered. |

## Gaps

- **Wrap Text**: files that were on the clipboard cannot be put back, and the notice says so. Formatted text comes back as plain text.
- **Link Transformer**: only `http` and `https` links open. The JavaScript has the language, `URL`, `URLSearchParams`, `atob` and `btoa`, but nothing that belongs to Node.js, such as `Buffer` or `require`.
- **Convt**: the output folder is typed, because the app's file picker cannot choose folders. It was tested with a stand-in program that follows Convt's documented output, not with the real app.
- **Paste Safely**: on Windows, finding the front app was checked on a real desktop, but reading the page address was not tried in a real browser. The macOS code for both has not been run. Firefox and its relatives on macOS do not tell their address, so a paste into them is confirmed if websites matter.
- The screens were not checked by eye in Tezbar.
