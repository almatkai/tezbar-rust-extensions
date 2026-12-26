mod fisher;
mod in_the_time_zone;
mod kit;
mod net;
mod oblique_strategies;
mod screenpipe;
mod secrets;
mod super_productivity;
mod tny;
mod tray;
mod typora_note_creator;
mod universal_inbox;

use serde_json::{json, Value};
use super_productivity::Tracking;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tezbar_port_kit::reply;

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "universal-inbox" => Port {
            id: "com.tezbar.native.universal-inbox",
            commands: &["index"],
        },
        "super-productivity" => Port {
            id: "com.tezbar.native.super-productivity",
            commands: &["menu-bar", "view-tasks", "view-today", "create-task", "current-task", "quick-add", "view-scheduled", "view-archived", "view-tags", "view-projects"],
        },
        "tny" => Port {
            id: "com.tezbar.native.tny",
            commands: &["manage-links", "shorten-selected-url-and-copy", "shorten-selected-url-and-replace"],
        },
        "in-the-time-zone" => Port {
            id: "com.tezbar.native.in-the-time-zone",
            commands: &["in-the-time-zone"],
        },
        "fisher" => Port {
            id: "com.tezbar.native.fisher",
            // The Fish shell has no version for Windows.
            commands: if cfg!(target_os = "macos") { &["list-installed-plugins", "search-plugins", "remove-plugin", "update-plugins"] } else { &[] },
        },
        "typora-note-creator" => Port {
            id: "com.tezbar.native.typora-note-creator",
            commands: &["create-note"],
        },
        "oblique-strategies" => Port {
            id: "com.tezbar.native.oblique-strategies",
            commands: &["get-oblique-strategy", "search-oblique-strategies", "generate-new-oblique-strategy"],
        },
        "screenpipe" => Port {
            id: "com.tezbar.native.screenpipe",
            commands: &["list-pipes"],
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
            if self.0 == "super-productivity" {
                tray::start::<Tracking>(ctx)?;
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "super-productivity" => tray::activate::<Tracking>(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "super-productivity" => tray::event::<Tracking>(ctx, params).await,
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
                "universal-inbox" => universal_inbox::handle(ctx, command, op, payload, state).await,
                "super-productivity" => super_productivity::handle(ctx, command, op, payload, state).await,
                "tny" => tny::handle(ctx, command, op, payload, state).await,
                "in-the-time-zone" => in_the_time_zone::handle(ctx, command, op, payload, state).await,
                "fisher" => fisher::handle(ctx, command, op, payload, state).await,
                "typora-note-creator" => typora_note_creator::handle(ctx, command, op, payload, state).await,
                "oblique-strategies" => oblique_strategies::handle(ctx, command, op, payload, state).await,
                "screenpipe" => screenpipe::handle(ctx, command, op, payload, state).await,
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
