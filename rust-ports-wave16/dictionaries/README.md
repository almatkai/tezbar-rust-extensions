# Dictionaries lane

Thirteen Raycast extensions for dictionaries, translation and Bible texts, written in Rust.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| DeepL API Usage | Check API Usage | Your DeepL API keys, added in the command | Keys are stored encrypted. The list shows used characters and the limit of each key. |
| Emoji (dlmoji) | Get Emoji | None. Your own Baidu or Deepmoji service is optional. | EmojiTranslate for sentences, Emojibase for finding emojis. |
| ESV Bible | Lookup Passage, Search Bible | Your free ESV API token | Copies or pastes passages with the chosen verse numbers, headings and footnotes. |
| French Verb Conjugation | Conjugate | None | About 7,000 verbs. The data is downloaded at first use and kept. |
| GrammariX | Improve Writing, Improve Selected Text, History, Saved Answers | None with Tezbar AI, or your own OpenAI key | History and saved answers stay on the computer. |
| Jisho | Translate Japanese, Search History | None | Jisho.org, with a local history. |
| Korean Spell Checker | Check Korean Spelling | None | Uses nara-speller.co.kr. Each correction can be chosen or left out. |
| Linguee | English with Chinese, German, Italian, Spanish and French | None | Both directions in each command. |
| Oxford Collocation Dictionary | Search a Word, Search Selected Text | None | Reads freecollocation.com. |
| Papago Translate | Translate | Your own Naver Cloud client ID and secret | Korean, English and Japanese, with a history. |
| Urban Dictionary Word of the Day | Word of the Day, Define Word of the Day, Random Word | None | Votes are shown when the service sends them. On 2026-12-24 it sent zero for the words that were tried. |
| Youdao Translate | Translate | Your own Youdao APP key and secret | 111 languages. |
| YouVersion Suggest | Look up by Name, Search by Phrase, Set Bible Preferences | None | Language, version and copy format are chosen in Set Bible Preferences. |

## Differences from the originals

- **Korean Spell Checker** uses the successor of its service. The old host speller.cs.pusan.ac.kr no longer exists in DNS (checked on 2026-12-24).
- **Emoji** no longer uses EmojiAll. On 2026-12-24 its text services answered `{"code":0,"msg":"error"}` and its search service answered `[]`. EmojiTranslate and the Emojibase data replace it.
- **Emoji** does not contain the shared Baidu keys of the original. Baidu needs your own keys.
- **Word of the Day** shows the word in a message. The original kept it in the subtitle of the command and renewed it every six hours. Tezbar does neither for extensions.
- **Search Selected Text** of the Oxford dictionary opens its result as a view.
- **French Verb Conjugation** has its own conjugation code. It downloads the data of `conjugation-fr` 0.3.4 from jsDelivr when it is first needed and does not contain it.

The services without a key were tried on 2026-12-24 and answered: Jisho, Linguee (German and Chinese), freecollocation.com, Urban Dictionary, EmojiTranslate and Emojibase, bible.com, the French data and nara-speller.co.kr.

## Gaps

- An extension cannot change Tezbar's search field, so typed text stays there on a second screen. That screen ignores it.
- Emoji has no "Phrases" section and no long descriptions, because only EmojiAll had them.
- Compound tenses with "être" show the masculine participle only.
- Not tried with real keys: DeepL, ESV, Papago, OpenAI, Tezbar AI, Baidu and Deepmoji. DeepL, ESV and Papago answered a wrong key with the expected error. The rest is covered by the local test server and synthetic replies only.
- Youdao could not be reached from the test network: openapi.youdao.com resolves, but three connections timed out. It is covered by the local test server only.
- On macOS the unit and protocol tests passed in a sandbox, with stand-ins for the clipboard, the keychain and other programs; nothing was tried in the app itself, with the real keychain or with a real account.
