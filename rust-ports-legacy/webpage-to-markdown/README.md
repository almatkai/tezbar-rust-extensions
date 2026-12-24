# Webpage to Markdown for Tezbar beta.24

Enter a public webpage URL to convert it with Jina Reader. The result offers the source URL, reading time, word count, and copy actions. The extension keeps the pinned options for metadata, YAML front matter, a links summary, and an optional user-owned Jina API key. [Source pin](source-pin.json) · [Reader API](https://jina.ai/reader/)

The port sends the submitted URL to Jina Reader. Its preview suppresses inline images, and the copied Markdown retains the image references returned by Reader. Raycast AI tool registration remains outside the launcher port. The beta.24 password preference is stored by Tezbar in the local profile.

Windows passed two Rust tests, the executable fixture, and the released beta.24 importer. The default binary converted the public Wikipedia Markdown article without a key. Jina returned HTTP 403 for two other public test pages. The executable fixture uses a local HTTP server and simulated clipboard and browser actions. Desktop behavior and Apple Silicon import remain unverified. [Fixture](tests/check_protocol.py) · [Windows import receipt](beta24-windows-import.json)
