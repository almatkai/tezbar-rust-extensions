mod kit;
mod raycast_gemini;
mod t3_chat;
mod llm_stats;
mod supermemory;
mod prompt_builder;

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
        "raycast-gemini" => Port {
            id: "com.tezbar.native.raycast-gemini",
            commands: &["history", "setDefaultModel", "askAI", "aiChat", "askAboutScreen", "askAboutSelectedScreen", "askAboutSelectedText", "summarize", "explain", "comment", "friendly", "professional", "synonym", "grammar", "longer", "shorter", "translate"],
        },
        "t3-chat" => Port {
            id: "com.tezbar.native.t3-chat",
            commands: &["ask-t3-chat"],
        },
        "llm-stats" => Port {
            id: "com.tezbar.native.llm-stats",
            commands: &["llm-arenas", "llm-benchmarks", "llm-models"],
        },
        "supermemory" => Port {
            id: "com.tezbar.native.supermemory",
            commands: &["add-memory", "search-memories", "search-projects"],
        },
        "prompt-builder" => Port {
            id: "com.tezbar.native.prompt-builder",
            commands: &["index", "export", "import"],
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
                "raycast-gemini" => raycast_gemini::handle(ctx, command, op, payload, state).await,
                "t3-chat" => t3_chat::handle(ctx, command, op, payload, state).await,
                "llm-stats" => llm_stats::handle(ctx, command, op, payload, state).await,
                "supermemory" => supermemory::handle(ctx, command, op, payload, state).await,
                "prompt-builder" => prompt_builder::handle(ctx, command, op, payload, state).await,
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
