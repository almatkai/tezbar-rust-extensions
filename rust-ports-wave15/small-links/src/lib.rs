mod antisocials;
mod orshot;
mod rdir;
mod the_forest_link;
mod tabstack;
mod kit;
mod namecrane;
mod cl1p;
mod u2l;
mod linkpilot;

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
        "antisocials" => Port {
            id: "com.tezbar.native.antisocials",
            commands: &["index"],
        },
        "orshot" => Port {
            id: "com.tezbar.native.orshot",
            commands: &["create-tweet-screenshot", "create-website-screenshot"],
        },
        "rdir" => Port {
            id: "com.tezbar.native.rdir",
            commands: &["create-link", "shorten-from-clipboard"],
        },
        "the-forest-link" => Port {
            id: "com.tezbar.native.the-forest-link",
            commands: &["go-to-a-random-site", "view-walk-history", "plant-a-website", "open-the-forest"],
        },
        "tabstack" => Port {
            id: "com.tezbar.native.tabstack",
            commands: &["extract", "generate", "research", "automate"],
        },
        "namecrane" => Port {
            id: "com.tezbar.native.namecrane",
            commands: &["get-balance", "manage-domains"],
        },
        "cl1p" => Port {
            id: "com.tezbar.native.cl1p",
            commands: &["save", "save-selected"],
        },
        "u2l" => Port {
            id: "com.tezbar.native.u2l",
            commands: &["shorten", "search-links"],
        },
        "linkpilot" => Port {
            id: "com.tezbar.native.linkpilot",
            commands: &["create-secret", "shorten-link"],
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
                "antisocials" => antisocials::handle(ctx, command, op, payload, state).await,
                "orshot" => orshot::handle(ctx, command, op, payload, state).await,
                "rdir" => rdir::handle(ctx, command, op, payload, state).await,
                "the-forest-link" => the_forest_link::handle(ctx, command, op, payload, state).await,
                "tabstack" => tabstack::handle(ctx, command, op, payload, state).await,
                "namecrane" => namecrane::handle(ctx, command, op, payload, state).await,
                "cl1p" => cl1p::handle(ctx, command, op, payload, state).await,
                "u2l" => u2l::handle(ctx, command, op, payload, state).await,
                "linkpilot" => linkpilot::handle(ctx, command, op, payload, state).await,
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
