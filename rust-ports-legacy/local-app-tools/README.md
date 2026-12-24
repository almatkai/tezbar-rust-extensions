# Wave 11 local app tools

This lane contains four native process extensions. The manifests retain the pinned Store UUIDs, command names and modes. Each package contains the pinned icon and Raycast license. The reference source and its checksums are in `upstream/` and `source-pins.json`.

| Queue row | Port | Commands | Workflow and remaining parity gaps |
| --- | --- | ---: | --- |
| 279 | SnippetsLab | 1 | Uses the installed `lab` helper for search and folder, tag, or language filters. Shows fragment previews and supports copy, paste, and opening a fragment. The filter picker is a list and previews render bounded plain text. A broad search displays up to 150 snippets. |
| 299 | Logseq | 3 | Searches page names in a file-based graph and opens Logseq page links. Quick Note and Add a Task append to the configured Markdown or Org journal after confirmation. Search uses substring and token matching in place of MiniSearch. Journal filenames support common year, month, and day tokens. Database graphs, uncommon date tokens, and the upstream Windows target remain uncovered. |
| 365 | Anybox | 15 | Searches links and filters by tag or folder through Anybox's loopback API. Supports current-tab and clipboard saves, note forms, sidebar lists, and the Anydock commands. The port uses lists in place of icon grids and opens links in the default browser. Search-engine suggestions, link previews, and bookmark editing actions remain uncovered. |
| 378 | Screen Studio | 11 | Uses the exact upstream URL route for every command. Tezbar acknowledges sending the request. Screen Studio handles recording state and ZIP creation. Four optional command flags are preserved in the manifest as upstream metadata. |

## Verification

`tests/build-macos.sh` uses the pinned Apple Silicon toolchain and `Cargo.lock`. It holds the shared Cargo lock through the serial build and executable copies. Debug info and incremental compilation are disabled.

Run `python3 tests/verify_macos.py verification-new` from the lane on the Tailscale Mac. The verifier checks the released beta.24 host hash, exercises the copied workers via JSONL, and passes those exact executables to the shared package importer. The fixture server takes the loopback port before starting Anybox tests, and verification aborts if the port is occupied. Desktop actions receive synthetic RPC replies. Journal appends target temporary graph fixtures. The import harness uses disposable profiles and verifies installed hashes and protocol metadata. Live app behavior and interactive GPUI rendering are outside this evidence.

The original four ZIPs and their receipts are in `verification/`. The current Logseq and Anybox ZIPs, beta.24 import receipt, and raw JSONL fixture trace are in `verification-write-fence/`. To reproduce the follow-up on Apple Silicon, run `python3 tests/verify_macos.py verification-new --port logseq --port anybox --trace`.

The worker consumes a session-bound write lease before appending to Logseq or sending a staged Anybox POST. Each Anybox note form shares one lease across Save and Save and Open. Switch Anydock and Open Anydock also use single-use action routes. Direct Anybox commands such as Paste and Save Current Tab dispatch during a new command launch. A replay of a consumed route yields a fresh action and asks the user to check the prior result.

Logseq captures the graph, journal directory, and journal entry identities before confirmation. It rechecks them before appending through the captured directory and file descriptors. After an append, Logseq asks Tezbar to close the launcher. The fixture cancels the request at that acknowledgement boundary and checks the resulting journal bytes. It also substitutes the graph, parent directory, and journal entry during confirmation and checks that both the original and replacement files retain their contents.
