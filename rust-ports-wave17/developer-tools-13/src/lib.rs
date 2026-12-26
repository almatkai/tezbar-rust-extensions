mod typst_symbols;
mod elm_search;
mod devin;
mod httpperf;
mod momentum;
mod oci;
mod oci_api;
mod oci_sign;
mod scss_compile;
mod sensible;
mod usememos;
mod holopin;
mod files;
mod kit;
mod places;
mod process;
mod script;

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
        "typst-symbols" => Port {
            id: "com.tezbar.native.typst-symbols",
            commands: &["index"],
        },
        "elm-search" => Port {
            id: "com.tezbar.native.elm-search",
            commands: &["nameSearch", "typeSearch"],
        },
        "devin" => Port {
            id: "com.tezbar.native.devin",
            commands: &["sessions", "create-session"],
        },
        "httpperf" => Port {
            id: "com.tezbar.native.httpperf",
            commands: &["analyze"],
        },
        "momentum" => Port {
            id: "com.tezbar.native.momentum",
            commands: &["project-empty", "project-node", "project-vite", "project-react", "project-vue"],
        },
        "oci" => Port {
            id: "com.tezbar.native.oci",
            commands: &["core", "email-delivery", "nosql-database", "object-storage", "vault"],
        },
        "scss-compile" => Port {
            id: "com.tezbar.native.scss-compile",
            commands: &["cmd_quickCompile", "cmd_watchCompile"],
        },
        "sensible" => Port {
            id: "com.tezbar.native.sensible",
            commands: &["index"],
        },
        "usememos" => Port {
            id: "com.tezbar.native.usememos",
            commands: &["list-memos", "open-memos"],
        },
        "holopin" => Port {
            id: "com.tezbar.native.holopin",
            commands: &["showStickers", "showBoard"],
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
                "typst-symbols" => typst_symbols::handle(ctx, command, op, payload, state).await,
                "elm-search" => elm_search::handle(ctx, command, op, payload, state).await,
                "devin" => devin::handle(ctx, command, op, payload, state).await,
                "httpperf" => httpperf::handle(ctx, command, op, payload, state).await,
                "momentum" => momentum::handle(ctx, command, op, payload, state).await,
                "oci" => oci::handle(ctx, command, op, payload, state).await,
                "scss-compile" => scss_compile::handle(ctx, command, op, payload, state).await,
                "sensible" => sensible::handle(ctx, command, op, payload, state).await,
                "usememos" => usememos::handle(ctx, command, op, payload, state).await,
                "holopin" => holopin::handle(ctx, command, op, payload, state).await,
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
