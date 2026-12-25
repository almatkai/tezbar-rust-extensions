# developer-tools-07

Eleven Raycast extensions as native Rust executables. Check the lane from the repository root with
`python rust-ports-wave17/tools/remote.py developer-tools-07`.

| Extension | Commands | Setup needed | Notes |
| --- | --- | --- | --- |
| `markdown-converter` | `convert-clipboard`, `convert-clipboard-org`, `convert-to-html`, `convert-to-google-docs`, `convert-to-word`, `convert-to-slack` | None | Reads rich text of Word, Word for the web, Google Docs, mails and web pages. |
| `tana-paste` | `convert-markdown-to-tana-paste` | None | |
| `qmd` | `keyword-search`, `vsearch`, `query`, `add-collection`, `manage-collections`, `update-collections`, `add-context`, `manage-contexts`, `get-document`, `status`, `generate-embeddings`, `cleanup`, `reset` | The program `qmd`; the extension offers to install it with npm or Bun and asks first | Reset asks twice and moves the index to the trash. |
| `microsoft-office` | `recent-powerpoint-slides`, `recent-word`, `recent-excel` | Office | **Windows only.** The lists are in the Windows registry, which is only read. |
| `justcolorpicker-raycast` | `color-picker` | None | |
| `saved-items` | `index` | None | Deleting asks first. |
| `google-maven-repository` | `show-google-maven-repository`, `search-google-maven-repository` | None | Uses the index of `wanandroid.com`, like the original. Without an answer it shows the groups of the last visit. |
| `git-buddy` | `write-commit-message`, `write-pr-description`, `list-branches` | `git`, a repository in the settings, and Tezbar's AI | Staging, committing, deleting and cleaning up happen only on a click; the last two also ask. Git gets argument lists, never a shell line. |
| `copee` | `copy-text-as-file`, `generate-file-from-clipboard`, `paste-file-from-clipboard` | None | Asks before it replaces a file that it did not write. |
| `ruby-evaluate` | `index` | Ruby | Code runs when the user asks for it, for at most 15 seconds, and shows at most 100 kB. The setting for fast evaluation runs it while typing, for at most 5 seconds. |
| `zalgo-text` | `index` | None | |

## Dropped

- **`raycast-google-palm`**: Google shut down the PaLM API on August 15, 2024
  (<https://ai.google.dev/palm_docs/deprecation>). All ten commands only send prompts to it. Gemini is
  already ported.

## How it was tested

The protocol tests use temporary folders, fake `git`, `ruby`, `qmd` and `npm` programs, a small local
server in place of `wanandroid.com`, and files in place of the clipboard's rich text and the lists of
Office. The test build cannot reach the real ones. The formats that `qmd` prints come from the source
of version 2.9.0.

## Gaps

- **Never tried for real:** the real clipboard, Word and Google Docs as source or target, the recent
  lists of an installed Office, a real `qmd`, `git` or `ruby`, and the answers of a real AI.
- **`markdown-converter`** reads rich text from the clipboard itself, because Tezbar offers extensions
  only plain text. Raw HTML inside Markdown is left out of the rich text.
- **`git-buddy`** has no setting for the AI model: the original lists only old ones, and Tezbar's own
  AI setting decides. The AI reads at most the first 100 kB of a diff.
- **`qmd`** stops embedding after 280 seconds, because Tezbar ends a command after five minutes. The
  next run goes on from there. `qmd` 2.9.0 takes the options for updating one collection and for
  pulling from Git but does nothing with them, so there "Update Index" updates all collections and "Pull & Update" does not pull.
- **`ruby-evaluate`** cannot take back what the code did, also when it was stopped.
- **`microsoft-office`** is not on macOS, because the original exists for Windows only.
