# Learning lane

Ten Raycast extensions for learning words, facts and scripts, written in Rust.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| Vocabulary Builder | Search and Manage Words, Manage Languages, Statistics and Overview, Quick Add | None | Words stay on the computer. Export writes a new text file and never replaces one. |
| Leitner Box | Create a Question, Daily Question, Information | None | Questions wait 1, 2, 4, 8 and 10 days in the five boxes. |
| Flashcards | Create, List, Tags, Quiz, Import, Export | None | Cards are Markdown in the format of the original. An export can be imported again. |
| Word4You | Learn Word, Compose Words, Flash Cards | Your own Google Gemini or Alibaba Qwen key | Uses no word4you program. The notebook is `word4you/vocabulary_notebook.md` in the chosen folder and has the original format. |
| Word Research | Discover Word, Word Stats | None | Checking a word sends it to wordresearch.xyz, which counts it. |
| Pronounce the Word | Pronounce | None | Free Dictionary API, Datamuse suggestions, recordings from Wikimedia Commons. |
| Language Detector | Selected Text to Detect, Text to Detect, Type to Detect | None. Tezbar AI is optional. | Detects on the computer with `whatlang`. The detector chosen in Text to Detect is used by all three commands. |
| Finnish Dictionary | Finnish to English, English to Finnish, Language to Language | None | RedFox dictionary, 42 languages, ten recent words per language pair. |
| Phonetic Typing | Phonetic Typing | None | Google Input Tools, 25 languages. |
| Manglish Keyboard | Type in Manglish, Browse Manglish History | None | Google Input Tools for Malayalam. The last 20 texts are kept. |

## Differences from the originals

- Deleting a word, language, card, notebook entry or history asks first.
- **Phonetic Typing** treats the whole search field as the sentence. Commit Word fixes a spelling, and Undo Last Word and Start Over leave words out, but the typed letters stay in the field, because a Tezbar extension cannot change the search field.
- **Language to Language** has the same limit: the text typed to find a language stays in the field. The next screen ignores it.
- **Word4You** commits the notebook after a change when Git is switched on. It pushes only with Sync with Git, after a confirmation. Sync merges entry by entry with the branch `main`.
- **Word4You** starts with `gemini-3.5-flash-lite` or `qwen3.8-flash`. Google gives `gemini-2.5-flash-lite` only to users who had it before, and Alibaba ends `qwen-flash` on 1 March 2027. A model saved earlier is used as long as the service has it, then its successor.
- **Pronounce the Word** asks Wikimedia Commons for a recording first. The three recordings of the dictionary service that were tried returned 404.
- **Language Detector** marks results that `whatlang` calls unreliable as "not certain". Short texts often are.

## Gaps

- Tezbar's file field cannot choose a folder, so the export folder of Vocabulary Builder is a text field.
- Recordings that are neither on Wikimedia Commons nor on the dictionary service cannot be played.
- The Raycast AI tools of Flashcards and Leitner Box are not included.
- Language Detector has one local detector instead of the original's choice of several libraries.
- Not tried against the real services: checking a word on wordresearch.xyz (it changes public counts), and Gemini, Qwen and Tezbar AI (they need keys). These are covered by the local test server and synthetic replies only.
- On macOS the unit and protocol tests passed in a sandbox, with stand-ins for the clipboard, the keychain and other programs; nothing was tried in the app itself, with the real keychain or with a real account.
