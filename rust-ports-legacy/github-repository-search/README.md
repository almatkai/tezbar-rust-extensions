# GitHub Repository Search

Native Tezbar beta.24 port for Windows and macOS. Search repositories, reopen visited repositories, browse releases, open repository sections, and copy a repository URL or clone command. The native implementation uses GitHub’s read-only REST endpoints. [Pinned Store source](https://github.com/raycast/extensions/tree/dccfc8877dd0e658295cb4b6d29b4a0a1b79baf8/extensions/github-repository-search)

Public searches work anonymously. Enter a personal access token for private repositories, GitHub Enterprise, or the `@me` account filter. Enterprise servers use the configured HTTPS API base. Browser OAuth and authenticated Enterprise access remain unverified. [Repository search API](https://docs.github.com/en/rest/search/search#search-repositories) · [Releases API](https://docs.github.com/en/rest/releases/releases#list-releases)

`cargo test --offline --locked -j1` checks query generation and link construction. Build with `--features fixture-network` and run `test_protocol.py --fixture` to check all workflows against loopback responses. Rebuild with the default features for installation. Run the test without `--fixture` to smoke-test public GitHub search, subject to the provider’s unauthenticated quota.
