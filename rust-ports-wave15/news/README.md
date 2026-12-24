# News

Ten news extensions. All of them show headlines and the summaries the sources provide, and open the site for the full article.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `kagi-news` | `kagi-news`, `time-travel` | none | Categories with favourites, Today in History, Coming Up, Chaos Index. Settings choose the parts of a story. Time Travel lists the editions of a day since July 9, 2025. |
| `inoreader` | `my-feed`, `saved-articles`, `sources`, `executive-summary` | An app registered at inoreader.com/developers with the redirect address `http://127.0.0.1:43917/callback`; its client ID and secret in the settings | Signs in through the browser. VIP sources, save, mark as read, mark all as read (asks first). Summaries use the AI set up in Tezbar. The sign-in is encrypted on Windows and kept in the login keychain on macOS. |
| `cyber-security-pulse` | `latest-news` | none | Six feeds by default, four levels decided by words, watchlist, denylist. A feed that fails is named; the others still show. |
| `music-news` | `index` | none | Reads the current `main` file of the project the original uses; the original is pinned to an old copy. |
| `orbita` | `orbita` | none | Uses the feed at its present address, `orbita.social.br`. |
| `techmeme` | `techmeme`, `river` | none | Reads the two public pages. The front page adds coverage to the River, and the River adds times to the front page. |
| `signal-500` | `search-signal-500` | none | Own search over all 500 sources, topic menu. |
| `tagesschau` | `show-latest-news` | none | 42 sections; the last one is remembered. |
| `consoledev` | `tools_list`, `betas_list`, `interviews_list` | none | The interview feed is alive but its last episode is from 2023. |
| `raycast-weekly-newsletter` | `browse-posts`, `subscribe`, `submit-content` | none | Posts are readable in place. The form only opens a prepared email; nothing is sent by the extension. |

Checked on December 24, 2026, on Windows: every command except the Inoreader ones and the two that open a page or an email was opened once against the real service. All answered.

## Gaps

- Inoreader was tested against a local imitation only, never with a real account. Whether Inoreader accepts the loopback redirect address for every app and plan is not confirmed.
- Inoreader needs the free port 43917 during the sign-in. When it is taken, the command says so.
- Inoreader asks for its own redirect address because the one of the original belongs to Raycast. Apps registered for the original need the new address.
- "Open Article in Background" is not offered: the host opens links in front only.
- `my-feed` keeps at most 500 articles in one session.
- Techmeme and the full text for an Inoreader AI summary are read from web pages. A new page layout at Techmeme leads to an error message until the reader is adapted.
- AI tools of the originals (see `aiToolsNotPorted`) and the Raycast widgets of `kagi-news` are not ported.
- On macOS the unit and protocol tests passed in a sandbox, with stand-ins for the clipboard, the keychain and other programs; nothing was tried in the app itself, with the real keychain or with a real account.
