# dev-helpers

Ten extensions for formulas, web pages, packages and requests. None needs an account or a key.

| Extension | Commands | Setup | Notes |
|---|---|---|---|
| `latex-board` | `search-templates`, `organize-equations`, `create-equation` | None | Equations are stored locally. The pictures come from the CodeCogs service, so it sees the formulas that are shown |
| `tex2typst` | `convert-tex-to-typst`, `convert-typst-to-tex` | None | Converts the clipboard offline and names commands it does not know. A broken formula leaves the clipboard alone |
| `webhook-sender` | `index` | None | Asks before every request and sends it once. Keeps saved webhooks and the last 50 requests |
| `defuddle` | `get-markdown`, `recent-markdown` | None. Optional URL | Reads a web page and turns the article into Markdown on this computer. Keeps the last 25 |
| `sitemap` | `search-sitemap` | None. Optional URL | Follows sitemap indexes, gzip files and `robots.txt` on the same site |
| `json-to-gcf-converter` | `convert-json` | None. Optional input and result preferences | Works offline |
| `schemastore` | `search-schema-store` | None | Public catalog of schemastore.org |
| `definitelytyped` | `search-types` | None | npm search, favorites are stored locally |
| `e18e-module-replacements` | `search-module-replacements` | None | Loads the `module-replacements` lists from jsDelivr and shows the saved ones when it does not answer |
| `manifest-viewer` | `view-manifest` | None. Optional URL | HLS and DASH manifests, with links to nested ones |

Shared code: `shared.rs` (views, host calls, downloads) and `tab.rs` (address of the browser tab).

## Checked

- GCF: 3000 generated JSON documents gave the same text as the published encoder.
- LaTeX and Typst: 740 formulas were compared with the published converter. The differences were
  read one by one; four were errors here and have been fixed.
- Protocol tests use a local fixture server and synthetic host effects.

## Gaps

- `defuddle`: the upstream library has special readers for some sites (video transcripts, chats,
  forums). They are not ported; such pages go through the general reader. Pages that build their
  text with JavaScript give a clear error or only the text in the HTML. The AI tool
  `extract-markdown` is not ported.
- `tex2typst`: `\newcommand` and other user macros are not expanded. Commands without a counterpart
  are kept as words and named in the message. Mixed column alignment of an `array` is dropped.
- `latex-board`: the template library is our own selection, not the upstream list.
- `json-to-gcf-converter`: whole numbers beyond 64 bits are rounded, as in the published encoder.
- `webhook-sender`: addresses and bodies are stored unencrypted in the history until it is cleared.
  Addresses with a user name and password are refused.
- `sitemap`: stops at 10,000 pages, 5 levels or 40 seconds.
- Reading the browser tab was tested with synthetic input only.
- On macOS the unit and protocol tests passed in a sandbox, with stand-ins for the clipboard, the keychain and other programs; nothing was tried in the app itself, with the real keychain or with a real account.
