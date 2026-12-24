mod kit;
mod python;
mod nixpkgs_search;
mod simple_icons;
mod phosphor_icons;
mod openrouter_model_search;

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
        "python" => Port {
            id: "com.tezbar.native.python",
            commands: &["search-pypi", "python-interpretor"],
        },
        "nixpkgs-search" => Port {
            id: "com.tezbar.native.nixpkgs-search",
            commands: &["index"],
        },
        "simple-icons" => Port {
            id: "com.tezbar.native.simple-icons",
            commands: &["index"],
        },
        "phosphor-icons" => Port {
            id: "com.tezbar.native.phosphor-icons",
            commands: &["search"],
        },
        "openrouter-model-search" => Port {
            id: "com.tezbar.native.openrouter-model-search",
            commands: &["search-openrouter"],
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
                "python" => python::handle(ctx, command, op, payload, state).await,
                "nixpkgs-search" => nixpkgs_search::handle(ctx, command, op, payload, state).await,
                "simple-icons" => simple_icons::handle(ctx, command, op, payload, state).await,
                "phosphor-icons" => phosphor_icons::handle(ctx, command, op, payload, state).await,
                "openrouter-model-search" => openrouter_model_search::handle(ctx, command, op, payload, state).await,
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
