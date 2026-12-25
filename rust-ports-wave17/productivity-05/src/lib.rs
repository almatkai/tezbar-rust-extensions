mod grok_ai;
mod kit;
mod lodash;
mod prompts_chat;
mod speech;
mod stream;
mod task;
mod text_format_improver;
mod zsh_aliases;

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
        "grok-ai" => Port {
            id: "com.tezbar.native.grok-ai",
            commands: &["ask", "history", "model"],
        },
        "prompts-chat" => Port {
            id: "com.tezbar.native.prompts-chat",
            commands: &["search-prompts", "browse-prompts", "random-prompt", "download-prompts", "browse-categories"],
        },
        "zsh-aliases" => Port {
            id: "com.tezbar.native.zsh-aliases",
            commands: &["manage-aliases"],
        },
        "text-format-improver" => Port {
            id: "com.tezbar.native.text-format-improver",
            commands: &["text-format"],
        },
        "lodash" => Port {
            id: "com.tezbar.native.lodash",
            commands: &["index"],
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
        match self.0 {
            "grok-ai" => "0.1.1",
            _ => env!("CARGO_PKG_VERSION"),
        }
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
                "grok-ai" => grok_ai::handle(ctx, command, op, payload, state).await,
                "prompts-chat" => prompts_chat::handle(ctx, command, op, payload, state).await,
                "zsh-aliases" => zsh_aliases::handle(ctx, command, op, payload, state).await,
                "text-format-improver" => text_format_improver::handle(ctx, command, op, payload, state).await,
                "lodash" => lodash::handle(ctx, command, op, payload, state).await,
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
