mod kit;
mod secrets;
mod tray;

mod control_d;
mod ntfy;
mod roblox;
mod roblox_log;
mod ticktick_plus;
mod tuya_smart;

use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tezbar_port_kit::reply;

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "tuya-smart" => Port {
            id: "com.tezbar.native.tuya-smart",
            commands: &["index", "menubar", "control-device"],
        },
        "ticktick-plus" => Port {
            id: "com.tezbar.native.ticktick-plus",
            commands: &["today", "inbox", "next7days", "projects", "eisenhower", "habits", "pomodoro", "search", "quick-add", "overdue", "tags", "completed", "filters", "manage-projects", "profile", "menu-bar", "background-check", "logout"],
        },
        "roblox" => Port {
            id: "com.tezbar.native.roblox",
            commands: &["show-user", "search-users", "get-my-account", "show-game", "search-games", "favourite-games", "playing-game", "favourite-game-players", "show-image"],
        },
        "control-d" => Port {
            id: "com.tezbar.native.control-d",
            commands: &["list-profiles", "modify-profile", "change-filters", "learn-my-ip", "status"],
        },
        "ntfy" => Port {
            id: "com.tezbar.native.ntfy",
            commands: &["ntfy"],
        },
        _ => return None,
    })
}

const NO_BACKGROUND: &str = "This extension has no background work";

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
                "tuya-smart" => tray::start::<tuya_smart::Pinned>(ctx)?,
                "ticktick-plus" => tray::start::<ticktick_plus::Status>(ctx)?,
                "roblox" => tray::start::<roblox::Players>(ctx)?,
                _ => {}
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "tuya-smart" => tray::activate::<tuya_smart::Pinned>(ctx, params).await,
                "ticktick-plus" => tray::activate::<ticktick_plus::Status>(ctx, params).await,
                "roblox" => tray::activate::<roblox::Players>(ctx, params).await,
                _ => Err(NO_BACKGROUND.into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "tuya-smart" => tray::event::<tuya_smart::Pinned>(ctx, params).await,
                "ticktick-plus" => tray::event::<ticktick_plus::Status>(ctx, params).await,
                "roblox" => tray::event::<roblox::Players>(ctx, params).await,
                _ => Err(NO_BACKGROUND.into()),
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
                "tuya-smart" => tuya_smart::handle(ctx, command, op, payload, state).await,
                "ticktick-plus" => ticktick_plus::handle(ctx, command, op, payload, state).await,
                "roblox" => roblox::handle(ctx, command, op, payload, state).await,
                "control-d" => control_d::handle(ctx, command, op, payload, state).await,
                "ntfy" => ntfy::handle(ctx, command, op, payload, state).await,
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
