mod clock;
mod random;
mod random_password_generator;
mod beat_per_minute;
mod dice_and_coin;
mod lorem_picsum;
mod days_until_christmas;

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
        "random-password-generator" => Port {
            id: "com.tezbar.native.random-password-generator",
            commands: &["index"],
        },
        "beat-per-minute" => Port {
            id: "com.tezbar.native.beat-per-minute",
            commands: &["calculate-bpm"],
        },
        "dice-and-coin" => Port {
            id: "com.tezbar.native.dice-and-coin",
            commands: &["toss-coin", "throw-dice", "throw-custom-dice"],
        },
        "lorem-picsum" => Port {
            id: "com.tezbar.native.lorem-picsum",
            commands: &["index", "list"],
        },
        "days-until-christmas" => Port {
            id: "com.tezbar.native.days-until-christmas",
            commands: &["index", "menu-bar"],
        },
        _ => return None,
    })
}

/// The app has one settings page for all extensions; it cannot open a single extension's page.
async fn open_settings(ctx: &ExtensionContext) -> CoreResult {
    let reply = ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    tezbar_port_kit::ui::checked(reply, "Tezbar could not open the settings")?;
    Ok(sdk::unchanged())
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
            if self.0 == "days-until-christmas" {
                days_until_christmas::start(ctx)?;
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "days-until-christmas" => days_until_christmas::background_activate(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "days-until-christmas" => days_until_christmas::background_event(ctx, params).await,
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
                "random-password-generator" => random_password_generator::handle(ctx, command, op, payload, state).await,
                "beat-per-minute" => beat_per_minute::handle(ctx, command, op, payload, state).await,
                "dice-and-coin" => dice_and_coin::handle(ctx, command, op, payload, state).await,
                "lorem-picsum" => lorem_picsum::handle(ctx, command, op, payload, state).await,
                "days-until-christmas" => days_until_christmas::handle(ctx, command, op, payload, state).await,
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
