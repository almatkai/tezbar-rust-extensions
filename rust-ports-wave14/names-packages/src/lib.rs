mod cdnjs;
mod npm_claimer;
mod repology_search;
mod apis_guru_search;
mod crt_name;
mod dns_lookup;
mod query_domains;
mod search_domain;
// Raycast offers it for Windows only.
#[cfg(windows)]
mod whost;
mod instant_domain_search;
mod kit;

use serde_json::Value;
use tezbar_port_kit::reply;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "cdnjs" => Port {
            id: "com.tezbar.native.cdnjs",
            commands: &["search-libraries"],
        },
        "npm-claimer" => Port {
            id: "com.tezbar.native.npm-claimer",
            commands: &["claim-npm-package"],
        },
        "repology-search" => Port {
            id: "com.tezbar.native.repology-search",
            commands: &["search"],
        },
        "apis-guru-search" => Port {
            id: "com.tezbar.native.apis-guru-search",
            commands: &["search-apis"],
        },
        "crt-name" => Port {
            id: "com.tezbar.native.crt-name",
            commands: &["search-apex"],
        },
        "dns-lookup" => Port {
            id: "com.tezbar.native.dns-lookup",
            commands: &["dns-lookup"],
        },
        "query-domains" => Port {
            id: "com.tezbar.native.query-domains",
            commands: &["check-domain-availability"],
        },
        "search-domain" => Port {
            id: "com.tezbar.native.search-domain",
            commands: &["search-domain", "history"],
        },
        #[cfg(windows)]
        "whost" => Port {
            id: "com.tezbar.native.whost",
            commands: &["whost"],
        },
        "instant-domain-search" => Port {
            id: "com.tezbar.native.instant-domain-search",
            commands: &["search-domains"],
        },
        _ => return None,
    })
}

struct Adapter(&'static str, Port);

impl Extension for Adapter {
    fn id(&self) -> &'static str {
        self.1.id
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        self.1.commands
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        op: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            let before = reply::before(op, state);
            let result = match self.0 {
                "cdnjs" => cdnjs::handle(ctx, command, op, payload, state).await,
                "npm-claimer" => npm_claimer::handle(ctx, command, op, payload, state).await,
                "repology-search" => repology_search::handle(ctx, command, op, payload, state).await,
                "apis-guru-search" => apis_guru_search::handle(ctx, command, op, payload, state).await,
                "crt-name" => crt_name::handle(ctx, command, op, payload, state).await,
                "dns-lookup" => dns_lookup::handle(ctx, command, op, payload, state).await,
                "query-domains" => query_domains::handle(ctx, command, op, payload, state).await,
                "search-domain" => search_domain::handle(ctx, command, op, payload, state).await,
                #[cfg(windows)]
                "whost" => whost::handle(ctx, command, op, payload, state).await,
                "instant-domain-search" => instant_domain_search::handle(ctx, command, op, payload, state).await,
                _ => Err("Unknown extension".into()),
            };
            reply::settle(before, state, result)
        })
    }
}

pub async fn run(slug: &'static str) -> Result<(), String> {
    let port = port(slug).ok_or("Unknown extension")?;
    sdk::serve(Adapter(slug, port)).await
}
