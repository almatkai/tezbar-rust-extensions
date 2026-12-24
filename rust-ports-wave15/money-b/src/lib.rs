mod kit;
mod secrets;
mod maybe;
mod ducat;
mod kurslog;
mod nif;
mod vietqr_transfer;
mod wlthy;
mod average_saham_indonesia;
mod bcassessment;
mod near_rewards;
mod evm_toolkit;

use serde_json::{json, Value};
use tezbar_port_kit::reply;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "maybe" => Port {
            id: "com.tezbar.native.maybe",
            commands: &["search-accounts", "search-transactions"],
        },
        "ducat" => Port {
            id: "com.tezbar.native.ducat",
            commands: &["record-transaction"],
        },
        "kurslog" => Port {
            id: "com.tezbar.native.kurslog",
            commands: &["exchange-rates", "check-rate", "exchangers", "favorites", "quick-search"],
        },
        "nif" => Port {
            id: "com.tezbar.native.nif",
            commands: &["nif"],
        },
        "vietqr-transfer" => Port {
            id: "com.tezbar.native.vietqr-transfer",
            commands: &["transfer-qr-generator"],
        },
        "wlthy" => Port {
            id: "com.tezbar.native.wlthy",
            commands: &["net-worth", "allocation", "by-country", "assets", "debts", "net-worth-menu-bar"],
        },
        "average-saham-indonesia" => Port {
            id: "com.tezbar.native.average-saham-indonesia",
            commands: &["average"],
        },
        "bcassessment" => Port {
            id: "com.tezbar.native.bcassessment",
            commands: &["search-address"],
        },
        "near-rewards" => Port {
            id: "com.tezbar.native.near-rewards",
            commands: &["near-rewards"],
        },
        "evm-toolkit" => Port {
            id: "com.tezbar.native.evm-toolkit",
            commands: &["toolkit", "explorer", "arkham", "metasleuth", "bubblemaps", "code", "debank", "zerion", "eip", "repository", "simulate"],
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

    fn initialize<'a>(&'a self, ctx: &'a ExtensionContext) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if self.0 == "wlthy" {
                wlthy::start(ctx)?;
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "wlthy" => wlthy::background_activate(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "wlthy" => wlthy::background_event(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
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
                "maybe" => maybe::handle(ctx, command, op, payload, state).await,
                "ducat" => ducat::handle(ctx, command, op, payload, state).await,
                "kurslog" => kurslog::handle(ctx, command, op, payload, state).await,
                "nif" => nif::handle(ctx, command, op, payload, state).await,
                "vietqr-transfer" => vietqr_transfer::handle(ctx, command, op, payload, state).await,
                "wlthy" => wlthy::handle(ctx, command, op, payload, state).await,
                "average-saham-indonesia" => average_saham_indonesia::handle(ctx, command, op, payload, state).await,
                "bcassessment" => bcassessment::handle(ctx, command, op, payload, state).await,
                "near-rewards" => near_rewards::handle(ctx, command, op, payload, state).await,
                "evm-toolkit" => evm_toolkit::handle(ctx, command, op, payload, state).await,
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
