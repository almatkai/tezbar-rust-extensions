# Names and packages

Rust ports of ten extensions that look up packages, APIs, domains and DNS records.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `cdnjs` | `search-libraries` | None | Copies or opens the latest file address of a library. |
| `npm-claimer` | `claim-npm-package` | npm token that may publish | Reserves a name with a tiny package, `0.0.1-alpha.1`. Asks first, sends once. |
| `repology-search` | `search` | None | Versions of one project in all repositories, with a repository filter. |
| `apis-guru-search` | `search-apis` | None | The directory is kept for a day. An older copy is used, and dated, when the service fails. |
| `crt-name` | `search-apex` | None | Subdomains from certificate logs. Filtering and sorting happen locally. |
| `dns-lookup` | `dns-lookup` | Optional Globalping token | Fast Check asks four public resolvers and the system's own. Global Check asks Globalping probes. |
| `query-domains` | `check-domain-availability` | query.domains API key | Checks a name with every extension of the TLD list. |
| `search-domain` | `search-domain`, `history` | None | Asks the registry over RDAP. If a registry has no RDAP, the result is "cannot tell", never "free". |
| `whost` | `whost` | None, Windows only | Changes only its own marked section of the hosts file. Windows asks for administrator rights. The previous file is kept as `hosts.previous`. |
| `instant-domain-search` | `search-domains` | None | Uses the service's public MCP server. |

## Checked against the real services

The production executables of the seven extensions that need no key were run once against their
services and returned real data: `cdnjs`, `repology-search`, `apis-guru-search`, `crt-name`,
`dns-lookup` (Fast Check, HTTPS and UDP), `search-domain` and `instant-domain-search`.
Everything else was tested with the local fixture server only.

## Gaps

- `npm-claimer`: never published to the real registry.
- `query-domains`: never used with a real key. Without one the service answers 403, so the shape of
  its results comes from the original extension's source. WHOIS and traffic data are loaded by
  "Show Details", not for every selected row.
- `whost`: the real hosts file, the administrator prompt and `ipconfig /flushdns` were not
  exercised, because tests must not change this computer.
- `dns-lookup`: Fast Check shows all resolvers together when the last one has answered. The
  extension's Global Check was tested with the fixture server only.
- `instant-domain-search`: the address used by the original accepts only the Raycast application.
  The public server has a daily index instead of live results and no affiliate links.
- `search-domain`: the original author's donation and feedback links are left out. Registry email
  addresses can be copied, not opened.
- `repology-search`: finds exact project names only, as its API does.
- Nothing was compiled or run on macOS.

## Shared kit

`web::Request::send` drops the status when a body cannot be read. Verisign ends its 404 for a free
`.com` that way, so `search-domain` asks again with `HEAD`.
