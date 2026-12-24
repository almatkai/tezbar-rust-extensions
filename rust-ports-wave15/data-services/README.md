# Data services

Ten Raycast extensions as native Rust executables from one crate. All run on Windows and macOS.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `posthog` | `feature-flags`, `cohorts`, `dashboards`, `persons`, `projects` | personal API key (`phx_`), region | A project key (`phc_`) is recognized and explained. |
| `one-dollar-stats` | `search-websites` | API key | The service cannot list sites, so the domains are kept in a local store. |
| `status-nerd` | `set-status`, `select-status`, `random-status`, `clear-status`, `meeting-status` | a token for Slack, GitLab or GitHub; iCal address for `meeting-status` | Every change of a status is confirmed first. Services are independent: one can fail while the others work. |
| `opensearch` | `console`, `api-explorer`, `command-palette`, `search`, `query-history`, `manage-connections` | a connection, or the address in the settings | Basic sign-in and AWS SigV4. Requests that may change data are confirmed. |
| `edgestore-raycast` | `setup-bucket`, `upload-files`, `manage-buckets` | bucket keys, entered in `setup-bucket` | Uploads are public and confirmed. At most 50 files and 200 MB at a time. |
| `awx-deploy` | `search-templates`, `favorite-templates`, `running-jobs`, `workflow-history` | AWX address and token | Launching and canceling are confirmed and sent once. `running-jobs` refreshes every 5 seconds. |
| `launchdarkly` | `list-feature-flags`, `recent-changes` | access token, project key | Read-only. |
| `pdsls` | `search-users`, `resolve-identity`, `plc-operation-log`, `view-lexicon` | none | DNS records are read over HTTPS from Cloudflare. |
| `integrations-sh` | `search-integrations`, `inspect-domain` | none | A discovery is public, so it is confirmed. |
| `phaseo` | `models` | API key | The catalogue is kept for an hour; Refresh Models reads it again. |

## Code

- `src/kit.rs`: stack of screens, forms, confirmations, retries of reads. Started as a copy of the one in
  `rust-ports-wave13/infrastructure`.
- `src/secrets.rs`: OpenSearch connections and EdgeStore buckets, encrypted for the current user on Windows and in the
  login keychain on macOS. All other keys are Tezbar preferences and are never stored by the extensions.
- One module per extension; the larger ones have a folder of the same name.

Reads are repeated twice when a service is overloaded. Changes are never repeated.

## Gaps

- `posthog`: the AI tools of the original (HogQL queries and others) are not included.
- `integrations-sh`: the progress of a discovery is not shown while it runs, only its result.
- `opensearch`: *Copy as curl* leaves out the password; curl asks for it. Answers above 4 MB are refused.
- `edgestore-raycast`: keys are checked by the first upload, not when they are saved. Only public file buckets work.
- `awx-deploy`: templates that ask for credentials, credential passwords or a missing inventory are opened in AWX. Other
  choices, such as labels or verbosity, use the values saved in the template. Figures of stages use the latest 100 runs.
- `status-nerd`: a rule in a calendar that repeats by hour, week number or day of the year counts only once. Events that
  last all day are skipped. Without an AI in Tezbar, ready-made statuses are offered.
- `launchdarkly`: code samples are on a screen of their own, because Tezbar has no submenus.
- No request was made with a real account; answers with a key follow the public documentation and the original code.
