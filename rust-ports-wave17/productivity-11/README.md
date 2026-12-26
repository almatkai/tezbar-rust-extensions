# Productivity 11

Rust ports of ten extensions for customer data, links, mail addresses, cards, videos and texts. All run on macOS
and Windows; none was dropped.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `pipedrive` | `index`, `add-contact`, `add-deal` | Company address ending in `.pipedrive.com`, personal API token | Search with details and photo; add and change contacts, deals and organizations; notes; photo upload. Asks before a possible duplicate. |
| `attio` | `lists`, `members-and-teams`, `notes`, `objects`, `people`, `companies`, `deals`, `create-person`, `create-company`, `create-deal`, `tasks`, `my-tasks`, `webhooks` | Access token of the workspace | Browse, search, sort, pin, create, change and delete; tables as CSV, Markdown or text in Downloads. A command names the access that the token lacks. |
| `mochi` | `createCard` | API key | A form with the fields of the deck's template. Decks are kept for five minutes. |
| `rebrandly` | `rebrandly` | API key | Browse, search, filter, create, change and delete links. |
| `cloudflare-email-routing` | `list-aliases`, `create-alias` | API token (Email Routing Rules: Edit, Zone: Read), Zone ID, destination address | Random or chosen aliases, labels, an optional pool of 20 waiting aliases. |
| `yourls` | `list-links`, `shorten-link` | Address of `yourls-api.php`, signature token | Uses `http` only if the address in the settings says so. |
| `split-video-scenes` | `index` | PySceneDetect (`scenedetect`) and FFmpeg; the command offers to install the first with `pipx` | One new folder with clips per video. |
| `zendesk` | `search-zendesk-support-center` | Domain of a public help center | Articles with preview, choice of language. |
| `translate-send-webpage-to-reader` | `translate-send-webpage-to-Reader` | Readwise token, an AI set up in Tezbar | Saves the page of the front browser window, translated or as it is. |
| `escape-regexp-characters` | `escape-regexp-characters` | None | Same result as `escape-string-regexp` 5: a hyphen becomes `\x2d`. |

## Behaviour worth knowing

- Every deletion asks first and names its target. Creating and changing is sent once. Without a clear answer the
  notice says that the change may have arrived and where to look. Only reads are tried a second time.
- Changing a record reads it again and sends only what was changed, so values the form does not show stay.
- Tokens travel in a header, for YOURLS in the body of a POST, and are never sent on after a redirect.
- `pipedrive` uses version 2 of the API for deals, people and organizations. Pipedrive announced the end of the
  version 1 endpoints of the original for 31 December 2025. Notes, photos and users are still in version 1.
- `cloudflare-email-routing` touches only rules whose name has the form this extension writes, that are for one
  address and only forward. Other rules and the catch-all rule are counted in the title of the list. A rule is read
  again before it is changed or deleted, and left alone if it is no longer an alias.
- `attio` cannot change the text of a task. As in the original, a new task is made and the old one deleted, after
  a question. The secret of a new webhook is shown once and can be saved to a file that only the user can read.
- `split-video-scenes` never uses a folder that holds something. Cancelling or closing the command ends
  PySceneDetect and everything it started.

## Gaps

- No port was tried with a real account, a real help center, a real AI or a real PySceneDetect. The tests use a
  local server and stand-ins. Try each once before release.
- `split-video-scenes`: the original goes on after its window is closed. Tezbar ends all programs of a command, so
  the command has to stay open. Progress is the log of PySceneDetect and the time so far, not a percentage.
- `translate-send-webpage-to-reader`: the page is loaded again by its address, so pages behind a sign-in and pages
  that are filled in by scripts cannot be read. The model is the one chosen in Tezbar. At most about 200 KB of text
  is translated, and the command stops after 285 seconds.
- `pipedrive`: a photo is uploaded as it is and has to be square already. A person or an organization is chosen in a
  list of its own. A job title is accepted by Pipedrive only after contact sync was set up.
- `attio`: "Send Email" is missing, because Tezbar opens only web addresses; the address can be copied. Drafts of
  unfinished forms are not kept. Locations and lists of linked records can only be changed in Attio. The setting
  "Verbose Logging" had nothing to do and was left out.
- `attio` and `rebrandly`: at most about 600 rows are loaded into one list.
- `cloudflare-email-routing`: rules made elsewhere are neither shown nor changed. The pool is filled up while the
  command waits, not in the background.
