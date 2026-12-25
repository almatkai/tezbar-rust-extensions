mod anytype;
mod bluesky;
mod kit;
mod secrets;
mod telegram;
mod tray;

use bluesky::Bell;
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
        "anytype" => Port {
            id: "com.tezbar.native.anytype",
            commands: &["create-object", "browse-spaces", "search-anytype", "add-to-list", "create-type"],
        },
        "bluesky" => Port {
            id: "com.tezbar.native.bluesky",
            commands: &["menu-bar-notifications", "home", "timeline", "search", "new-post", "notifications", "recent-posts"],
        },
        "telegram" => Port {
            id: "com.tezbar.native.telegram",
            commands: &["authenticate", "browse-chats", "send-message", "view-saved-messages", "send-saved-message"],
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
            if self.0 == "bluesky" {
                tray::start::<Bell>(ctx)?;
            }
            if self.0 == "telegram" {
                telegram::start(ctx);
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "bluesky" => tray::activate::<Bell>(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "bluesky" => tray::event::<Bell>(ctx, params).await,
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
                "anytype" => anytype::handle(ctx, command, op, payload, state).await,
                "bluesky" => bluesky::handle(ctx, command, op, payload, state).await,
                "telegram" => telegram::handle(ctx, command, op, payload, state).await,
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
