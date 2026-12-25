# media-01

Twelve Raycast extensions as native Rust executables. `src/shared.rs` holds the screens, rows, forms,
downloads and clipboard helpers, `net.rs` the requests, `pictures.rs` decoding and conversion,
`secrets.rs` encryption for the current user, `tray.rs` the menu, `words.rs` the word lists.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| ai-gen | `createImage`, `createImageEdit`, `createImageVariation`, `completeText` | OpenAI API key | The 60 newest pictures are kept in the extension's own folder. |
| fetch-youtube-transcript | `fetch-youtube-transcript` | [yt-dlp](https://github.com/yt-dlp/yt-dlp) installed | Saves a text file or copies. |
| icons8 | `search-icons` | Icons8 API key | Download as SVG, PNG or JPG in own size and color; pinned and recent icons. |
| jira-search-self-hosted | `issue`, `open-issues`, `board`, `project` | server address, access token | https only. A redirect is refused, so the token never goes to another server. |
| memorable-generate-password | `index` | none | Word lists are downloaded once and kept; an own file works too. |
| obsidian-tasks | `list-tasks`, `edit-task`, `mark-done`, `add-task`, `quick-add-task`, `menubar-item` | path of one Markdown file | Only the line of the task changes. If that line was changed meanwhile, nothing is written. |
| passphrase-generator | `length`, `strength` | none | The word list is downloaded once and kept. |
| pixabay | `searchimages`, `searchvideos` | Pixabay API key | |
| random-email | `generate-copy`, `generate-paste` | none | |
| slackmojis | `slackmojis-search` | none | Emojis are copied as files. |
| two-factor-authentication-code-generator | `index`, `backup`, `restore` | none | Secrets are encrypted for the current user. A backup is plain text, and the port asks first. |
| youtube-thumbnail | `get-thumbnail` | none | Takes the link from the clipboard when it opens; keeps a history. |

Passwords come from the random source of the operating system.

## Dropped

**colorify** recolors Raycast's own themes. Tezbar has only the themes Light, Dark and System, so there is
nothing to recolor.

## Gaps

- **ai-gen**: OpenAI has retired the models, the small sizes (256 and 512) and the variations service the
  original used. The port uses `gpt-image-2.6-flare`, and makes variations through the edit service. The
  service sends pictures instead of addresses, so there is no Copy URL. Temperature and the
  other sampling options work only with `gpt-6-luna`.
- **obsidian-tasks**: marking a recurring task as done does not add its next occurrence.
- **icons8**: padding works only for SVG, a background only for SVG and JPG.
- **jira-search-self-hosted** shows its own signs in place of the server's icons.
- **memorable-generate-password** uses the EFF word list in place of the Oxford 3000.
- **two-factor-authentication-code-generator** does not read the export links of Google Authenticator.
- AI tools of the original extensions are not ported.
- **Not tried with real services or programs**: OpenAI, Icons8, Pixabay and Jira need a key or a server, and
  yt-dlp and Obsidian were replaced by stand-ins. The ports ran against local answers in the shapes of the
  real services. The macOS keychain was replaced by a file in the tests.

## Checks

`python rust-ports-wave17/tools/remote.py media-01` printed `media-01 PASSED` on 2026-12-25: 54 unit tests on
Windows, 53 on macOS (one is for Windows encryption), and 19 protocol tests on each. All twelve packages were
also imported into Tezbar beta.35 on Windows.
