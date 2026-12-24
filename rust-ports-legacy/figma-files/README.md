# Figma File Search

The port searches files and branches in Figma teams, keeps local starred and recently opened files, and opens validated Figma file links from the clipboard. The Quicklook command shows local starred and visited files. [Pinned Store source](source-pin.json)

For team search, enter up to five comma-separated team IDs and a user-owned Figma personal access token with `folders:read`. The Rust process uses the documented `/v2` folder routes, including nested folders. It processes six folders per scan and offers Scan More Folders for larger teams. Figma limits the folder scope for public OAuth applications, so this port uses a personal token in the masked Tezbar preference. [Figma folders API](https://developers.figma.com/docs/rest-api/folders-endpoints/) · [Personal access token setup](https://developers.figma.com/docs/rest-api/personal-access-tokens/)

Search uses filenames, folder paths, and team IDs. The port opens web links and omits file thumbnails, page navigation within documents, the Figma desktop-app selector, and OAuth. The protocol test uses a synthetic account on loopback and disposable local history. macOS execution, desktop Quicklook, and a live Figma token remain unverified.
