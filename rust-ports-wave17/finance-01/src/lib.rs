mod raynab;
mod mercury;
mod wise_accounts;
mod monzo;
mod fake_financial_data;
mod hide_mail;
mod shell_alias;
mod just_breathe;
mod files;
mod kit;
mod money;
mod secrets;
mod tray;

use fake_financial_data::Generator;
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
        "raynab" => Port {
            id: "com.tezbar.native.raynab",
            commands: &["activeBudget", "transactions", "transaction", "scheduleTransaction", "accounts", "budget", "unreviewed"],
        },
        "mercury" => Port {
            id: "com.tezbar.native.mercury",
            commands: &["view-transactions", "search-transactions", "view-cards", "view-statements", "menu-bar-balance"],
        },
        "wise-accounts" => Port {
            id: "com.tezbar.native.wise-accounts",
            commands: &["get-profiles", "get-balances", "get-transactions", "display-balances"],
        },
        "monzo" => Port {
            id: "com.tezbar.native.monzo",
            commands: &["show_accounts", "transfer_money"],
        },
        "fake-financial-data" => Port {
            id: "com.tezbar.native.fake-financial-data",
            commands: &["copy-account-number", "copy-iban", "copy-sort-code", "copy-swift", "menu-bar-commands"],
        },
        "hide-mail" => Port {
            id: "com.tezbar.native.hide-mail",
            commands: &["index", "create", "list-emails"],
        },
        "shell-alias" => Port {
            id: "com.tezbar.native.shell-alias",
            commands: &["alias", "create-alias"],
        },
        "just-breathe" => Port {
            id: "com.tezbar.native.just-breathe",
            commands: &["start-breathing"],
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
            match self.0 {
                "raynab" => tray::start::<raynab::Unreviewed>(ctx)?,
                "mercury" => tray::start::<mercury::Balances>(ctx)?,
                "wise-accounts" => tray::start::<wise_accounts::Balances>(ctx)?,
                "fake-financial-data" => tray::start::<Generator>(ctx)?,
                _ => {}
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "raynab" => tray::activate::<raynab::Unreviewed>(ctx, params).await,
                "mercury" => tray::activate::<mercury::Balances>(ctx, params).await,
                "wise-accounts" => tray::activate::<wise_accounts::Balances>(ctx, params).await,
                "fake-financial-data" => tray::activate::<Generator>(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "raynab" => tray::event::<raynab::Unreviewed>(ctx, params).await,
                "mercury" => tray::event::<mercury::Balances>(ctx, params).await,
                "wise-accounts" => tray::event::<wise_accounts::Balances>(ctx, params).await,
                "fake-financial-data" => tray::event::<Generator>(ctx, params).await,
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
                "raynab" => raynab::handle(ctx, command, op, payload, state).await,
                "mercury" => mercury::handle(ctx, command, op, payload, state).await,
                "wise-accounts" => wise_accounts::handle(ctx, command, op, payload, state).await,
                "monzo" => monzo::handle(ctx, command, op, payload, state).await,
                "fake-financial-data" => fake_financial_data::handle(ctx, command, op, payload, state).await,
                "hide-mail" => hide_mail::handle(ctx, command, op, payload, state).await,
                "shell-alias" => shell_alias::handle(ctx, command, op, payload, state).await,
                "just-breathe" => just_breathe::handle(ctx, command, op, payload, state).await,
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
