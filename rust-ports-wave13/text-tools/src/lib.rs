mod toolbox;
mod markdown_to_plain_text;
mod silent_mention;
mod spell;
mod discord_timestamps;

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
        "toolbox" => Port {
            id: "com.tezbar.native.toolbox",
            commands: &["index"],
        },
        "markdown-to-plain-text" => Port {
            id: "com.tezbar.native.markdown-to-plain-text",
            commands: &["index"],
        },
        "silent-mention" => Port {
            id: "com.tezbar.native.silent-mention",
            commands: &["index", "copy-zero-width-space"],
        },
        "spell" => Port {
            id: "com.tezbar.native.spell",
            commands: &["index"],
        },
        "discord-timestamps" => Port {
            id: "com.tezbar.native.discord-timestamps",
            commands: &["timestamp"],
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
                "toolbox" => toolbox::handle(ctx, command, op, payload, state).await,
                "markdown-to-plain-text" => markdown_to_plain_text::handle(ctx, command, op, payload, state).await,
                "silent-mention" => silent_mention::handle(ctx, command, op, payload, state).await,
                "spell" => spell::handle(ctx, command, op, payload, state).await,
                "discord-timestamps" => discord_timestamps::handle(ctx, command, op, payload, state).await,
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
