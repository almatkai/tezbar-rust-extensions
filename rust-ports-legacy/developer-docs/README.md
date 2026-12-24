# Developer documentation Rust ports

These standalone schema-3 process extensions target Tezbar 0.3.0-beta.24 (`03cc540`) and Rust SDK `413d0cc6923023d14188315ba405b40b49f68fd1`. The [source pins](source-pins.json) record the queue position, store identity, revision and commands. Each package carries its own copy of the pinned Raycast MIT notice and source metadata.

| Queue row | Port and commands | Workflow |
| --- | --- | --- |
| 337 | Laravel Docs · `index` | Browse 19 pinned version catalogs, persist the version selection, search titles, sections and URL slugs, and open or copy results. |
| 275 | DevDocs · `search-docsets`, `search-entries`, `import-docs` | Browse preferred and available sets, match official aliases, open a nested or argument-scoped entry index, filter by entry name and type, and import the enabled sets from the website's JSON export. |
| 315 | Search Stack Exchange Sites · `commandSearchStackOverflow` | Choose a public site, search with keywords and `.tags`, open the question and top answers in Tezbar, and open or copy the canonical question URL. |

## Verification

Run from this directory on Windows with the pinned Rust toolchain and warmed Cargo cache.

```powershell
$env:CARGO_TARGET_DIR = (Resolve-Path '../../rust-ports-wave4/search-reference/target').Path
$env:CARGO_INCREMENTAL = '0'
cargo test --offline --locked -j1
cargo build --offline --locked -j1 --bins
python -B tests/test_protocol.py (Join-Path $env:CARGO_TARGET_DIR 'debug')
```

The five Rust tests cover the pinned Laravel catalogs, DevDocs ranking and URL construction, and Stack Exchange parsing. The JSONL suite uses the actual binaries, disposable data directories, the embedded Laravel catalogs and a numeric loopback HTTP fixture. It checks source pins, protocol identity, typed search, dropdowns, host actions, pagination, import validation and persistence. The Windows live smoke also exercised the public DevDocs catalog and JavaScript entry index plus Stack Exchange site discovery, search, question detail and answers.

The released Windows beta.24 importer verified all three retained ZIPs with fresh profiles and checked the installed binaries' hashes and command metadata. See [the import receipt](beta24-windows-import.json) for SHA-256 values. Released-host import, binary protocol fixtures and live endpoint smoke are the Windows checks completed here. Interactive desktop behavior and macOS remain unverified.

## Port differences and limits

- Laravel uses the pinned sidebar catalogs for local ranked search. The results cover page names, documentation sections and slugs. This leaves out the Algolia full-text matches, highlighted snippets and subsection anchors.
- DevDocs uses native file-picking and saves only the validated slash-separated docset slugs. The import stays in the form after showing confirmation. A saved Quick Link opens the chosen docset on devdocs.io. The nested `Search Entries` action and the required `slug` argument open native entry search. The configured entry action order is preserved. The DevDocs desktop app action is macOS-only, with a browser action available on Windows.
- DevDocs ranks entries by exact, substring and subsequence matches on names and types. It shows 60 rows at a time and caps visible matches at 500 per query. The catalog and up to four entry indexes are cached in memory for an hour. The original Fuse.js ranking and remote docset icons are outside this port.
- Stack Exchange uses anonymous API access with its public quota and backoff. Discovery fetches at most six 100-site pages and caches the validated site list for 30 days. Searches fetch at most 20 questions. The reader displays up to five answers sorted by votes with attribution and upstream links. The question and answer previews cap Markdown size and omit inline images and raw HTML. The last selected site and up to 250 visited URLs persist.
- Public requests have a five-second timeout, fixed endpoints, no redirects and capped response bodies. For reproducibility, the binary accepts an explicit numeric-loopback HTTP origin in `TEZBAR_DEVELOPER_DOCS_FIXTURE_ORIGIN`.
