mod buildkite;
mod codex_manager;
mod figma_variables;
mod files;
mod folder_cleaner;
mod gemini_cli;
mod namecheap;
mod putio;
mod shared;

use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tezbar_port_kit::reply;

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "folder-cleaner" => Port {
            id: "com.tezbar.native.folder-cleaner",
            commands: &["cleanFolder"],
        },
        "gemini-cli" => Port {
            id: "com.tezbar.native.gemini-cli",
            commands: &["sessions"],
        },
        "codex-manager" => Port {
            id: "com.tezbar.native.codex-manager",
            commands: &["mcp-servers", "skills", "doctor"],
        },
        "figma-variables" => Port {
            id: "com.tezbar.native.figma-variables",
            commands: &["index"],
        },
        "putio" => Port {
            id: "com.tezbar.native.putio",
            commands: &["files", "search-files", "new-transfer", "transfers", "history"],
        },
        "buildkite" => Port {
            id: "com.tezbar.native.buildkite",
            commands: &["search-pipelines", "my-builds"],
        },
        "namecheap" => Port {
            id: "com.tezbar.native.namecheap",
            commands: &["domains"],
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
                "folder-cleaner" => folder_cleaner::handle(ctx, command, op, payload, state).await,
                "gemini-cli" => gemini_cli::handle(ctx, command, op, payload, state).await,
                "codex-manager" => codex_manager::handle(ctx, command, op, payload, state).await,
                "figma-variables" => figma_variables::handle(ctx, command, op, payload, state).await,
                "putio" => putio::handle(ctx, command, op, payload, state).await,
                "buildkite" => buildkite::handle(ctx, command, op, payload, state).await,
                "namecheap" => namecheap::handle(ctx, command, op, payload, state).await,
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
