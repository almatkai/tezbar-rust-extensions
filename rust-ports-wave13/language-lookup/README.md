# language-lookup

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| simple-dictionary | `search`, `history`, `list` | none | Free Dictionary API. The last 50 words and all favorites are kept on this computer. |
| dict-cc | `translate`, `translate-from-clipboard`, `translate-from-selection` | none | Reads the site's result page for the typed term. "en de Home" overrides the languages. Recordings play through the app. |
| wordreference | `searchTranslations` | none | Suggestions, 43 dictionaries, recent searches. Translations open in the browser. |
| naver-search | `naver-search`, `naver-search-selected`, `naver-shopping-search`, `naver-koreng-dict`, `naver-korean-dict`, `naver-sinokor-dict` | none | One history for all commands. |
| deepcast | `index` and 33 language commands | DeepL API key | A key ending in `:fx` uses the free host. Links in the text are kept. |

`src/shared.rs` holds the helpers the five modules share. Test pages and answers are invented.

Checked on 2026-12-23 with a few manual requests (about ten to dict.cc, up to five to each of the others): the dictionary API, dict.cc pages and audio,
WordReference suggestions, and Naver's general and dictionary suggestions.

## Gaps

- **WordReference translations are not shown in Tezbar.** The dictionary pages answer programs
  with a browser check (HTTP 418). The original extension sends the cookie that passes it; this
  port does not. It never requests those pages, so the translation view and the preview pane are
  replaced by "Open Translation in Browser".
- **Naver Shopping has no suggestions.** The host used by the original, `ac.shopping.naver.com`,
  no longer exists in DNS. The command opens the search for what was typed and keeps history.
- **Deepcast was not run against DeepL**, because no key was available. Requests and answers are
  tested with a local server.
- Deepcast reads plain text from the clipboard, because the app does not give extensions the
  HTML there. Formatting other than links written in the text is lost.
- The transliteration covers Cyrillic, Greek, Arabic and accented Latin letters.
- dict.cc has dictionaries only for some language pairs; the others show a message.
- macOS: the code has no platform-specific parts, but it was not tested there.
