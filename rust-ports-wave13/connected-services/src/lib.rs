mod discord;
mod hue;
mod stripe;
mod wakatime;
mod miro;
mod secrets;
mod shared;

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
        "discord" => Port {
            id: "com.tezbar.native.discord",
            commands: &["sendMessage", "addWebhook"],
        },
        "hue" => Port {
            id: "com.tezbar.native.hue",
            commands: &["controlLights", "controlGroups", "setScene", "toggleAllLights"],
        },
        "stripe" => Port {
            id: "com.tezbar.native.stripe",
            commands: &["manage-profiles", "fill-checkout", "balance-transactions", "balance", "charges", "connected-accounts", "events", "payment-intents", "create-a-new-invoice", "create-a-new-payment", "create-a-new-product", "create-a-new-subscription", "manage-customers", "create-coupon", "create-coupon-quick", "create-payment-link"],
        },
        "wakatime" => Port {
            id: "com.tezbar.native.wakatime",
            commands: &["summary", "coding-insights", "leaderboard", "private-leaderboards", "today-summary"],
        },
        "miro" => Port {
            id: "com.tezbar.native.miro",
            commands: &["create-board", "list-boards", "list-recent-boards"],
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
            if self.0 == "wakatime" {
                wakatime::start(ctx)?;
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(
        &'a self,
        _ctx: &'a ExtensionContext,
        params: &'a Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "wakatime" => wakatime::background_activate(params),
                _ => Err("This extension has no background task".into()),
            }
        })
    }

    fn background_event<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        params: &'a Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "wakatime" => wakatime::background_event(ctx, params).await,
                _ => Err("This extension has no tray item".into()),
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
                "discord" => discord::handle(ctx, command, op, payload, state).await,
                "hue" => hue::handle(ctx, command, op, payload, state).await,
                "stripe" => stripe::handle(ctx, command, op, payload, state).await,
                "wakatime" => wakatime::handle(ctx, command, op, payload, state).await,
                "miro" => miro::handle(ctx, command, op, payload, state).await,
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
