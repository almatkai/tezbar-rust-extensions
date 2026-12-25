# fun-02

Thirteen Raycast extensions in native Rust. None of them needs an account. Snapzy and Thock control
programs that exist only on macOS, so those two are macOS only; the others run on Windows and macOS.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| evil-insult | `generate-evil-insult` | connection | One insult with its details from evilinsult.com. |
| findnearby | `index` | none | Opens a Google Maps search, or copies its address. |
| hidden-icons | `find-hidden-icon` | none | Four difficulty modes, 5 to 60 seconds, best score per mode. |
| ipa-translator | `english-to-ipa`, `danish-to-ipa`, `swedish-to-ipa`, `czech-to-ipa` | connection for the first use of a language | The dictionaries of the original. |
| jokes | `get-jokes` | connection | JokeAPI, always in its safe mode. |
| nhl | `nhlScores`, `nhlStandings`, `searchPlayers` | connection | Public feeds of the NHL. |
| perchance-generator | `index` | name of a generator, connection | Puts the text together itself; see below. |
| simon | `index` | connection for the first sounds | 20 levels. |
| snapzy | the 16 commands of the original | macOS and the app Snapzy | Sends the app its links. |
| thock | `toggleThock`, `switchKey` | macOS and the app Thock with `thock-cli` | Turns the sounds on and off and chooses a sound pack. |
| twitch-chat | `index` | name of a channel, connection | Reads the chat without an account. |
| virtual-pet | `index`, `menu-bar` | none | Six animals. The menu bar item (notification area on Windows) refreshes every minute. |
| wordle | `play_en-US`, `play_de-DE`, `show_history` | connection for the first use of a language | One word a day in both languages, the same word as in the original. |

Dropped: **bttv-emote**. BetterTTV answers the emote search of the original with 403 "unauthorized", and
its site says that a search needs an account.

Word lists, dictionaries and sounds are not part of the lane. They are loaded from a fixed revision of
Raycast's public repository when they are first needed, and kept.

## What differs

- **simon, hidden-icons**: no confetti. The ids of the fields never change, so a quick key press meets
  the right one. Simon goes on without sounds when they cannot be loaded, and says so.
- **virtual-pet**: own drawings instead of the animated pictures. The icon in the menu bar cannot
  change, so an emoji shows the mood; on Windows it is in the tooltip. Healing sets the hunger value
  from the cleanliness, as the original does.
- **wordle**: Tezbar cannot empty the search field, so a word stays there after it was sent; the next
  one is typed right after it. Yellow letters are counted, so a letter is not yellow more often than
  it is missing. The history does not give away the word of a running game. "Play the Next Puzzle"
  appears after midnight.
- **ipa-translator**: the result is written while typing. A failed download is explained and can be
  tried again.
- **nhl**: the numbers of the two teams stood under the wrong names, some flags were wrong, and one
  season was fixed in the code; this is corrected. "All" players finds everybody, not only former
  players. The club from Utah has its present name and code; the old setting still works.
- **perchance-generator**: the service that the original asked is gone (HTTP 410), and Perchance has
  none that returns finished text. The lists of the generator are loaded from Perchance and put together
  here: lists in lists, odds, `{a|b}`, `{1-9}`, imports, named values, `selectOne`, `selectMany`,
  `selectUnique`, `joinItems`, plurals, upper, title and sentence case. A generator that needs more gets
  a message and "Open in Browser".
- **twitch-chat**: 100 messages are kept. After five failed attempts it stops and offers "Try Again".
  "/me" messages are left out, as in the original.
- **thock**: `thock-cli` only hands an order to the app, which runs by itself, so nothing has to stay
  alive. The tool has another command for switching than when the original was made. It does not tell
  whether the sounds are on, so the last order is remembered; the first one turns them on.
- **snapzy**: Tezbar hides its window first, so it is not in the picture.

## Limits for what strangers write

- Perchance: 1 MB for a generator, 12 imports, 50,000 lines, 48 levels, a fixed amount of work and
  20,000 bytes of text. No script is ever run, and the result is shown as plain text.
- Twitch: 64 KB for a frame, 1,000 characters for a message, 50 for a name. Characters that turn or hide
  text are removed. Nothing in a message is a link or an action.

## Checked

`python rust-ports-wave17/tools/remote.py fun-02` passed on macOS and Windows on 25 December 2026. The protocol
tests use local servers (also for the chat), a stand-in for `thock-cli`, and synthetic clipboard, paste,
dialog, sound and menu bar calls. A few public requests confirmed the answers of evilinsult.com, JokeAPI, the
NHL and Perchance, and the format of the word lists and dictionaries. The places of the daily words were
compared with the original's own calculation.

## Gaps

- Tezbar shows tags and small texts of a row without the colours of the original, for example for the
  winner in nhl or a warning in virtual-pet.
- nhl: no small club logos inside texts, because the app shows pictures only on their own.
- perchance-generator: no JavaScript, no odds that are worked out, no consumable lists and no verb forms.
  Plurals follow simple rules.
- virtual-pet: feeding from the menu is seen in the values only; there is no notice.
- simon: the four fields are plain colours, chosen with the cursor and Enter as in the original.
- Nothing was tried in the app itself, with the real chat of Twitch, or with the real apps Snapzy and Thock.
