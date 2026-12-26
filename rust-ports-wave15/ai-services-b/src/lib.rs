mod kit;
mod manus_api;
mod openrouter_manager;
mod models_dev;
mod ai_stats;
mod kimi_for_coding;
mod botpress;
mod chatbase;
mod minimax_ai;
mod cloudflare_ai;
mod manus;
mod manus_manager;
mod talk;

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
        "openrouter-manager" => Port {
            id: "com.tezbar.native.openrouter-manager",
            commands: &["show-credits", "show-api-keys", "create-api-key", "update-api-key"],
        },
        "models-dev" => Port {
            id: "com.tezbar.native.models-dev",
            commands: &["search-models", "search-providers"],
        },
        "ai-stats" => Port {
            id: "com.tezbar.native.ai-stats",
            commands: &["view"],
        },
        "kimi-for-coding" => Port {
            id: "com.tezbar.native.kimi-for-coding",
            commands: &["kimi-for-coding-usage"],
        },
        "botpress" => Port {
            id: "com.tezbar.native.botpress",
            commands: &["list-bots"],
        },
        "chatbase" => Port {
            id: "com.tezbar.native.chatbase",
            commands: &["search-agents"],
        },
        "minimax-ai" => Port {
            id: "com.tezbar.native.minimax-ai",
            commands: &["ask-ai", "ai-chat"],
        },
        "cloudflare-ai" => Port {
            id: "com.tezbar.native.cloudflare-ai",
            commands: &["query-cloudflare-ai", "conversations"],
        },
        "manus" => Port {
            id: "com.tezbar.native.manus",
            commands: &["list-tasks"],
        },
        "manus-manager" => Port {
            id: "com.tezbar.native.manus-manager",
            commands: &["recent-tasks", "create-task"],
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
            "cloudflare-ai" => "0.1.1",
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
                "openrouter-manager" => openrouter_manager::handle(ctx, command, op, payload, state).await,
                "models-dev" => models_dev::handle(ctx, command, op, payload, state).await,
                "ai-stats" => ai_stats::handle(ctx, command, op, payload, state).await,
                "kimi-for-coding" => kimi_for_coding::handle(ctx, command, op, payload, state).await,
                "botpress" => botpress::handle(ctx, command, op, payload, state).await,
                "chatbase" => chatbase::handle(ctx, command, op, payload, state).await,
                "minimax-ai" => minimax_ai::handle(ctx, command, op, payload, state).await,
                "cloudflare-ai" => cloudflare_ai::handle(ctx, command, op, payload, state).await,
                "manus" => manus::handle(ctx, command, op, payload, state).await,
                "manus-manager" => manus_manager::handle(ctx, command, op, payload, state).await,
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
