# developer-tools-06

Six Raycast extensions as native Rust executables. Check the lane from the repository root with
`python rust-ports-wave17/tools/remote.py developer-tools-06`.

| Extension | Commands | Setup needed | Notes |
| --- | --- | --- | --- |
| `kubernetes` | `get-pods`, `get-deployments`, `get-statefulsets`, `get-nodes`, `get-daemonsets`, `get-services`, `get-configmaps`, `get-endpoints`, `get-namespaces`, `get-persistentvolumes`, `get-persistentvolumeclaims`, `get-events`, `get-limitranges`, `get-podtemplates`, `get-replicationcontrollers`, `get-resourcequotas`, `get-replicasets` | A kubeconfig with a current context | Only reads. Talks to the cluster directly; `kubectl` is not needed. Signs in with a token, a client certificate or the sign-in program named in the kubeconfig. |
| `google-cloud-run` | `index` | `gcloud`, signed in, with a project; a region in the settings | Migrating traffic asks first and names service, revision, project and region. |
| `xcode-cloud` | `builds.command`, `start-build.command` | Issuer ID, key ID and `.p8` file of App Store Connect | Works on Windows too, because it only uses Apple's web interface. Starting a build asks first. |
| `blockchain-explorer-search` | `search`, `list-explorers` | None | 31 explorers. Token names on Ethereum come from CoinGecko and are kept for a day. |
| `osint-web-check` | `osint-web-check` | None | Twelve checks of a website, and searches on other sites. The checks connect to the website directly. |
| `fibonacci-sequence` | `index` | None | |

## Dropped

- **`codegrepper`**: the service is gone. On 2026-12-25 every address of Grepper answered with a
  redirect to `https://you.com/`.

## How it was tested

The protocol tests use temporary folders, a fake `gcloud`, a fake sign-in program for Kubernetes, and
small local servers in place of clusters, App Store Connect, websites, WHOIS and DNS. The test build
of `osint-web-check` refuses every address that a test does not list. `tests/tls` holds
certificates and keys made for these tests; nothing else trusts them.

## Gaps

- **Never tried for real:** a cluster, `gcloud`, an App Store Connect key, and the checks of
  `osint-web-check` against a public website.
- **`kubernetes`** can change nothing in a cluster, open no port forward and list no Secrets,
  because the original cannot either. Tokens of the old `auth-provider` kind are used but not
  renewed; the cluster's tool has to do that.
- **`google-cloud-run`** lists the services of the region in the settings only.
- **`xcode-cloud`** lists at most 5000 branches of a repository and says so.
- **`blockchain-explorer-search`** has no "Create Quicklink", because Tezbar has no Quicklinks, and
  no logos of the networks. The clipboard appears only when it holds something that can be searched.
  "Polygon Mumbai" opens its own site; the original opened the main network. The other addresses are
  those of the original; nobody checked that each site still exists.
- **`osint-web-check`** asks `whois.internic.net`, which does not know every ending. When it does not
  know a name, it is asked again for the last two parts of the name. DNS records carry their correct types, which
  the original mixes up, and a certificate that is not trusted is shown as such.
