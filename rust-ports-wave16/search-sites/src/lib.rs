mod browsers;
mod history;
mod kit;
mod regions;
mod suggest;
mod brave_search;
mod bing_search;
mod brave_search_with_results;
mod ecosia_search;
mod you_com_search;
mod scira;
mod google_advanced_search;
mod google_scholar;
mod semantic_scholar;
mod search_regexp;
mod get_direct_link;
mod github_users;
mod speed_dial;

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
        "brave-search" => Port {
            id: "com.tezbar.native.brave-search",
            commands: &["index"],
        },
        "bing-search" => Port {
            id: "com.tezbar.native.bing-search",
            commands: &["search"],
        },
        "brave-search-with-results" => Port {
            id: "com.tezbar.native.brave-search-with-results",
            commands: &["index", "imageSearch"],
        },
        "ecosia-search" => Port {
            id: "com.tezbar.native.ecosia-search",
            commands: &["index"],
        },
        "you-com-search" => Port {
            id: "com.tezbar.native.you-com-search",
            commands: &["search"],
        },
        "scira" => Port {
            id: "com.tezbar.native.scira",
            commands: &["search-scira"],
        },
        "google-advanced-search" => Port {
            id: "com.tezbar.native.google-advanced-search",
            commands: &["google-advanced-search"],
        },
        "google-scholar" => Port {
            id: "com.tezbar.native.google-scholar",
            commands: &["search-articles"],
        },
        "semantic-scholar" => Port {
            id: "com.tezbar.native.semantic-scholar",
            commands: &["index"],
        },
        "search-regexp" => Port {
            id: "com.tezbar.native.search-regexp",
            commands: &["searchRegexp"],
        },
        "get-direct-link" => Port {
            id: "com.tezbar.native.get-direct-link",
            commands: &["index"],
        },
        "github-users" => Port {
            id: "com.tezbar.native.github-users",
            commands: &["list"],
        },
        "speed-dial" => Port {
            id: "com.tezbar.native.speed-dial",
            commands: &["list-rooms", "add-room"],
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
                "brave-search" => brave_search::handle(ctx, command, op, payload, state).await,
                "bing-search" => bing_search::handle(ctx, command, op, payload, state).await,
                "brave-search-with-results" => brave_search_with_results::handle(ctx, command, op, payload, state).await,
                "ecosia-search" => ecosia_search::handle(ctx, command, op, payload, state).await,
                "you-com-search" => you_com_search::handle(ctx, command, op, payload, state).await,
                "scira" => scira::handle(ctx, command, op, payload, state).await,
                "google-advanced-search" => google_advanced_search::handle(ctx, command, op, payload, state).await,
                "google-scholar" => google_scholar::handle(ctx, command, op, payload, state).await,
                "semantic-scholar" => semantic_scholar::handle(ctx, command, op, payload, state).await,
                "search-regexp" => search_regexp::handle(ctx, command, op, payload, state).await,
                "get-direct-link" => get_direct_link::handle(ctx, command, op, payload, state).await,
                "github-users" => github_users::handle(ctx, command, op, payload, state).await,
                "speed-dial" => speed_dial::handle(ctx, command, op, payload, state).await,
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
