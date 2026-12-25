mod gitpod;
mod kit;
mod secrets;
mod spiceblow_database;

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
        "spiceblow-database" => Port {
            id: "com.tezbar.native.spiceblow-database",
            commands: &["search-database"],
        },
        "gitpod" => Port {
            id: "com.tezbar.native.gitpod",
            commands: &["open_in_gitpod", "feedback_form", "gitpod_dashboard", "menubar"],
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
            if self.0 == "gitpod" {
                gitpod::menu::start(ctx)?;
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(gitpod::menu::restored(ctx, params))
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(gitpod::menu::clicked(ctx, params))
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
            let result = match (self.0, command) {
                ("gitpod", gitpod::menu::KEY) => return gitpod::menu::handle(ctx, op, payload).await,
                ("gitpod", _) => gitpod::handle(ctx, command, op, payload, state).await,
                ("spiceblow-database", _) => spiceblow_database::handle(ctx, op, payload, state).await,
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
