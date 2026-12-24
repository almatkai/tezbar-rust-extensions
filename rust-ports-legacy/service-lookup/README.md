# Service lookup ports for Tezbar beta.24

Four standalone Rust process workers implement the pinned commands using protocol 1. Each has a schema-3 source manifest with the original launcher names, modes, titles and arguments. The Store UUIDs, source commits, and original manifest hashes are in [source-pins.json](source-pins.json).

| Package | Binary | Command inventory |
| --- | --- | --- |
| IMDb Search | imdb | Views: combined, movies, series, games |
| Reddit Search | reddit-search | Views: index, search-subreddits. No-view: quick-search-subreddit |
| Temporary Email | temporary-email | No-view: index |
| Vercel | vercast | Views: search-projects, search-deployments, search-components, search-domains, check-domain-availability, search-ai-gateway-models, search-ai-gateway-logs, ai-gateway-leaderboard, ai-gateway-playground, service-status. Menu bar: menu-bar-deployments. No-view: open-latest-deployment |

## Setup and coverage

Credentials belong in the extension's masked password preferences. The workers read them from the session, send them only to the intended provider, and omit them from local storage and diagnostics. Credential persistence is managed by the Tezbar host.

- **IMDb Search** uses the user's OMDb key for films, series, and detailed title metadata. The Games view looks up video games through the public IMDb autocomplete endpoint because OMDb documents movie, series and episode as search types. The combined view can include these suggestions. Games display the available suggestion metadata and an IMDb link. Suggestions are limited and use an undocumented response format. Movie and series searches show the first OMDb results page. [OMDb API](https://www.omdbapi.com/) · [IMDb Search Suggestions](https://help.imdb.com/article/imdb/discover-watch/search-suggestions-faq/GMTLFVRZF8KZBUEU)
- **Reddit Search** uses an existing approved Reddit OAuth access token with read scope and the app's User-Agent. Enter the User-Agent in Reddit's documented format, including the platform, app ID, version, and contact Reddit handle. Replace the token in preferences when it expires. Post and subreddit search return one result page, with post sorting, subreddit-scoped search, a text post detail, and locally saved favorite subreddits. Quick Search opens the subreddit or its web search without credentials. Sign-in, automatic token refresh, anonymous feed scraping, persistent result caching, recent searches, and a native comment viewer are outside this port. [Reddit Data API Wiki](https://support.reddithelp.com/hc/en-us/articles/16160319875092-Reddit-Data-API-Wiki)
- **Temporary Email** generates a fresh random UUID mailbox, opens the selected provider's inbox, and copies the address. The original Maildrop and Harakirimail choices both use public receive-only mailboxes. The browser handles inbox contents. [Maildrop](https://maildrop.cc/how-it-works/) · [Harakirimail](https://harakirimail.com/)
- **Vercel** uses an access token for account projects, deployments, domains and inference logs. Team ID optionally scopes the account results and Dashboard Owner optionally supplies a team slug or username for links. The deploy menu shows provider status and up to 25 recent deployments with a 15-minute refresh. Projects, deployments, domains and logs are bounded to the first page. Projects and deployments link to the dashboard or deployment URL. Project mutations, environment management, deployment cancellation and build logs remain in the dashboard. [Vercel REST API](https://vercel.com/docs/rest-api)
- **Vercel AI Gateway** reads the public model catalog and the pinned leaderboard export for models, labs and providers. Model detail shows catalog fields and pricing. The leaderboard shows latest share or provider token-volume rank. It omits historical comparisons, spend ranking and model routing controls. The pinned leaderboard export and inference log routes are undocumented and subject to provider changes or access restrictions. The playground takes a text prompt and a model ID, with a separate inference key. Submitting uses the user's inference quota. [Vercel AI Gateway APIs](https://vercel.com/docs/ai-gateway/sdks-and-apis)
- **Vercel Service Status** lists components, active incidents, scheduled maintenance, and recent incidents. The incident detail shows the provider's updates. Search Components includes the pinned Geist index. [Vercel Status](https://www.vercel-status.com/) · [Geist](https://vercel.com/geist/introduction)

## Windows validation

The protocol suite starts the actual binaries with synthetic loopback providers and mock desktop effects. It checks the command inventory via the SDK protocol-info entry point, exercises all 20 command IDs, verifies host effect payloads, and covers authentication, redirects, rate limits, bad input, and menu refresh. Production smoke exercises offline paths and requires zero provider requests. Desktop import and presentation, macOS binaries, and live authenticated provider behavior remain unverified.

Run from this directory. The shared target avoids duplicating dependencies. The fixture workers accept only a numeric loopback HTTP origin. Build without the feature to get the normal HTTPS workers.

```powershell
$env:CARGO_TARGET_DIR = (Resolve-Path ../../rust-ports-wave4/search-reference/target).Path
$env:CARGO_INCREMENTAL = "0"
$env:CARGO_PROFILE_DEV_DEBUG = "0"
$env:CARGO_PROFILE_TEST_DEBUG = "0"
cargo test --offline --locked -j1
cargo build --offline --locked -j1 --bins --features fixture-network
python tests/protocol.py "$env:CARGO_TARGET_DIR/debug"
cargo build --offline --locked -j1 --bins
python tests/protocol.py "$env:CARGO_TARGET_DIR/debug" --production-smoke
```
