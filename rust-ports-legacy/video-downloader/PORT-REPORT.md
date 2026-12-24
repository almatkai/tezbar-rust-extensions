# Row 39 Video Downloader port

The source and assets come from Raycast commit `886cbd73fe377ad1d8f0c17083e6cd4c96748a33` and Git tree `c0a493e3d5d0b3cba29360cc4fd3f5d4e31582ea`. The package script checks the 22 pinned blobs and the MIT root license. The launcher inventory is the single `index` command. The two AI tools in the upstream manifest are Raycast tools and are represented by Rust domain helpers only.

## Review changes

- Submit starts a tracked download outside the SDK session lock. The beta.24 host polls the active view through its command refresh policy. Progress changes and the final result are read from the session's task. Replayed submit IDs and unissued callbacks are rejected. Cancel, session disposal and orderly shutdown signal the task. On macOS, cancellation kills the process group and reaps yt-dlp.
- The selected output root contains a private staging directory. yt-dlp receives a relative template that contains only a bounded sanitized ID slot and an extension slot. Its JSON-encoded file reports must resolve to regular files directly inside that staging directory. Publishing uses a hard link with no overwrite. Reveal and clipboard routes recheck the file and its root before calling the host.
- Format selections match the displayed metadata options and supported output containers. The settings action uses beta.24's extensions section. Errors and exported logs use the same redaction policy before entering the view state.

## Scope limits

The original download can reuse partial files on retry and may skip an existing file before transferring it. Private staging removes partial files, and collision detection occurs when publishing a complete file. Publishing requires a filesystem with hard-link support. Process-tree cancellation has native Apple Silicon evidence. Windows uses taskkill tree mode, which has not been exercised. The browser-tab bridge, native AI-tool registration, warning presentation and provider-specific behavior have remaining parity gaps. Tests use generated or mock media, no browser data or live credentials.

See the row 39 beta.24 evidence for the exact candidate ZIP, executable hash, released host import receipt and protocol trace. The previous source-freeze report remains in the store evidence directory as historical review material.
