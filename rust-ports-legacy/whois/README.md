# Whois for Tezbar beta.24

Look up a domain or public IP address. Whois discovers the authoritative HTTPS RDAP endpoint in IANA’s bootstrap catalog and shows public registration data, nameservers, and dates when the registry provides them. A missing record can open a configured registrar lookup. [Source pin](source-pin.json) · [IANA bootstrap catalog](https://www.iana.org/assignments/rdap-dns)

The native form accepts an empty launcher argument. Automatic browser-tab detection, port 43 WHOIS fallback, and IP geolocation remain outside the port. Registry redaction still applies. [Executable fixture](tests/check_protocol.py)

Windows passed the Rust tests, executable JSONL fixtures, and the released beta.24 importer. The default executable retrieved public registration data for `example.com` and `1.1.1.1`. Live desktop interactions and Apple Silicon remain unverified. [Windows import receipt](beta24-windows-import.json)
