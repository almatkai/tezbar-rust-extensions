# Word Search

Eight native commands search for synonyms, antonyms, rhymes, spellings, adjectives, missing letters, sound-alikes, and suggestions. Results support copying or pasting, definition details, history, and selected-text search. The vocabulary selector is available for suggestions and sound-alikes. [Pinned Store source](source-pin.json)

Datamuse provides the lookup results. Its current public endpoint works without an account. Datamuse has announced an API-key requirement starting February 1, 2027, and its current API docs do not describe key transport. This build uses the current public contract. [Datamuse API](https://www.datamuse.com/api/)

Run `cargo test --offline --locked -j1`, build with `--features fixture-network`, and run `python test_protocol.py target/debug/tezbar-word-search.exe` for the synthetic JSONL suite. Rebuild with default features for installation. The process smoke accepts `--production` for offline launch coverage or `--live` for a live read-only rhyme query. Windows and macOS share the process protocol. Interactive clipboard delivery and macOS execution remain unverified.
