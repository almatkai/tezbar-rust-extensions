mod pm2;
mod neon;
mod virtualbox_power_switch;
mod envoyer;
mod moco;
mod oss_browser;
mod position_size_calculator;
mod rhttp;
mod android_versions;
mod big_o;
mod kit;
mod places;
mod process;
mod secrets;
mod tray;
mod wire;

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
        "pm2" => Port {
            id: "com.tezbar.native.pm2",
            commands: &["main", "api"],
        },
        "neon" => Port {
            id: "com.tezbar.native.neon",
            commands: &["list-api-keys", "list-projects"],
        },
        "virtualbox-power-switch" => Port {
            id: "com.tezbar.native.virtualbox-power-switch",
            commands: &["index"],
        },
        "envoyer" => Port {
            id: "com.tezbar.native.envoyer",
            commands: &["index"],
        },
        "moco" => Port {
            id: "com.tezbar.native.moco",
            commands: &["moco", "moco_today", "moco_menu_bar", "start_timer", "edit_timer", "menu_bar_tools"],
        },
        "oss-browser" => Port {
            id: "com.tezbar.native.oss-browser",
            commands: &["oss-manager"],
        },
        "position-size-calculator" => Port {
            id: "com.tezbar.native.position-size-calculator",
            commands: &["index"],
        },
        "rhttp" => Port {
            id: "com.tezbar.native.rhttp",
            commands: &["index"],
        },
        "android-versions" => Port {
            id: "com.tezbar.native.android-versions",
            commands: &["search-android-version"],
        },
        "big-o" => Port {
            id: "com.tezbar.native.big-o",
            commands: &["big-o"],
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
            if self.0 == "moco" {
                tray::start::<moco::Bar>(ctx)?;
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "moco" => tray::activate::<moco::Bar>(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "moco" => tray::event::<moco::Bar>(ctx, params).await,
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
                "pm2" => pm2::handle(ctx, command, op, payload, state).await,
                "neon" => neon::handle(ctx, command, op, payload, state).await,
                "virtualbox-power-switch" => virtualbox_power_switch::handle(ctx, command, op, payload, state).await,
                "envoyer" => envoyer::handle(ctx, command, op, payload, state).await,
                "moco" => moco::handle(ctx, command, op, payload, state).await,
                "oss-browser" => oss_browser::handle(ctx, command, op, payload, state).await,
                "position-size-calculator" => position_size_calculator::handle(ctx, command, op, payload, state).await,
                "rhttp" => rhttp::handle(ctx, command, op, payload, state).await,
                "android-versions" => android_versions::handle(ctx, command, op, payload, state).await,
                "big-o" => big_o::handle(ctx, command, op, payload, state).await,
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
