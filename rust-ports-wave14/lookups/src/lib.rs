mod bible;
mod the_noble_quran;
mod viacep;
mod cnpj_lookup;
mod rdw_kentekencheck;
mod have_i_been_pwned;
mod ipinfo;
mod isdown;
mod duden;
mod number_research;
mod html;
mod shared;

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
        "bible" => Port {
            id: "com.tezbar.native.bible",
            commands: &["bibleSearch"],
        },
        "the-noble-quran" => Port {
            id: "com.tezbar.native.the-noble-quran",
            commands: &["quran", "favorite"],
        },
        "viacep" => Port {
            id: "com.tezbar.native.viacep",
            commands: &["find-address", "find-cep"],
        },
        "cnpj-lookup" => Port {
            id: "com.tezbar.native.cnpj-lookup",
            commands: &["find-cnpj-information"],
        },
        "rdw-kentekencheck" => Port {
            id: "com.tezbar.native.rdw-kentekencheck",
            commands: &["index"],
        },
        "have-i-been-pwned" => Port {
            id: "com.tezbar.native.have-i-been-pwned",
            commands: &["breached-account", "pwned-password", "history"],
        },
        "ipinfo" => Port {
            id: "com.tezbar.native.ipinfo",
            commands: &["my-ip", "ip-info", "history"],
        },
        "isdown" => Port {
            id: "com.tezbar.native.isdown",
            commands: &["search"],
        },
        "duden" => Port {
            id: "com.tezbar.native.duden",
            commands: &["search-duden-de"],
        },
        "number-research" => Port {
            id: "com.tezbar.native.number-research",
            commands: &["discover-number", "view-stats"],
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
                "bible" => bible::handle(ctx, command, op, payload, state).await,
                "the-noble-quran" => the_noble_quran::handle(ctx, command, op, payload, state).await,
                "viacep" => viacep::handle(ctx, command, op, payload, state).await,
                "cnpj-lookup" => cnpj_lookup::handle(ctx, command, op, payload, state).await,
                "rdw-kentekencheck" => rdw_kentekencheck::handle(ctx, command, op, payload, state).await,
                "have-i-been-pwned" => have_i_been_pwned::handle(ctx, command, op, payload, state).await,
                "ipinfo" => ipinfo::handle(ctx, command, op, payload, state).await,
                "isdown" => isdown::handle(ctx, command, op, payload, state).await,
                "duden" => duden::handle(ctx, command, op, payload, state).await,
                "number-research" => number_research::handle(ctx, command, op, payload, state).await,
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
