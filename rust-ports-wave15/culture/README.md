# culture lane

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| Quran Quick Insert | Search Quran | None | Loads the Uthmani and Imlai texts from Quran.com once, accepts them only when all 114 surahs and 6,236 ayahs are there, then works offline. The text is never changed; only the search ignores marks and letter variants. |
| Bhagavad Gita Quotes | Read Quotes | None; RapidAPI key only for that source | Sanskrit and translation come unchanged from vedicscriptures.github.io, with chapter, verse and translator. AI answers are marked as such. |
| Bible Q&A (Gamaliel) | Bible Q&A | None | Answers and verse links come from gamaliel.ai. Up to 20 questions in one conversation. |
| Moon Mansions | Show Moon Info, Moon in Menu Bar | None | Computed offline. The menu refreshes every 15 minutes. |
| I Ching Divination | I Ching Divination | None | Three coins, six throws, own short texts. |
| Persian Calendar | Persian Calendar, Today's Date | None | Offline. Today is the date in Iran. |
| United Nations | UN Documents, UN News, UN Photos, UN Press, UN Site Index | AI provider for summaries | The site index is kept for a week. |
| Vade Mecum | Look Up Legislation | None | 79 laws from planalto.gov.br. Wording the site shows struck through is no longer in force and is left out. |
| NUSMods | Search NUS Courses | Disqus public key for reviews | Uses last year's list until the new one is published. |
| Tategaki | Japanese Vertical Text | None | Reads the selection, or else the clipboard. |

## Gaps

- **UN Documents** searches the UN Digital Library, not documents.un.org. That API answered 403
  without a token that only its own web page is meant to make, and the port does not imitate it.
  The library covers UN documents, but it is a different catalogue. Release dates, fuzzy full-text
  search and a full-text language filter have no equivalent there; the language only decides which
  PDF comes first. Subjects are typed instead of picked. The library's `robots.txt` closes `/search`
  to crawlers; the port sends one request per search or page the user asks for, but the
  coordinator should decide whether that is acceptable.
- **UN Press** shows the beginning of a release from the feed. The full pages answer programs with
  a browser check, so they open in the browser.
- **UN Photos**: the site itself had no preview for its newest photos when checked. They show a
  picture sign.
- **UN text-to-speech** needed another Raycast extension and is left out. AI summaries are shown as text.
- **Gamaliel** answers appear when complete, not word by word.
- **Today's Date** shows a notice when run. The launcher has no subtitle that updates itself.
- **Persian Calendar** marks today but cannot preselect it.
- **I Ching**: the upstream table that turns lines into a hexagram is wrong for some throws. This
  port follows the King Wen order, so results can differ.

## Checked

Protocol tests use a local server and placeholder verses. The built extensions were also run once
against the live UN News, UN Press, UN Photos, UN site index (six languages), UN Digital Library,
planalto.gov.br (four laws), NUSMods, Quran.com and vedicscriptures services. Gamaliel's API was asked
one question by hand. Not checked live: RapidAPI and Disqus, which need a key, and macOS.
