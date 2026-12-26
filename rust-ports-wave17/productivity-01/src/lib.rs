mod openai_gpt;
mod whisper_dictation;
mod claude;
mod texts;
mod browser_ai;
mod prompt_stash;
mod markdown_to_rich_text;
mod unitex;
mod compat;
mod html;
mod kit;
mod stream;
mod tab;
mod task;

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
        "openai-gpt" => Port {
            id: "com.tezbar.native.openai-gpt",
            commands: &["ai"],
        },
        "whisper-dictation" => Port {
            id: "com.tezbar.native.whisper-dictation",
            commands: &["dictate-simple", "dictate", "download-model", "dictation-history", "configure-ai", "dictate-with-prompt"],
        },
        "claude" => Port {
            id: "com.tezbar.native.claude",
            commands: &["ask", "saved", "history", "conversation", "model"],
        },
        "texts" => Port {
            id: "com.tezbar.native.texts",
            commands: &["whatsapp", "telegram", "mail"],
        },
        "browser-ai" => Port {
            id: "com.tezbar.native.browser-ai",
            commands: &["content", "ask", "inspect", "youtube", "custom"],
        },
        "prompt-stash" => Port {
            id: "com.tezbar.native.prompt-stash",
            commands: &["index", "export-prompts", "import-prompts"],
        },
        "markdown-to-rich-text" => Port {
            id: "com.tezbar.native.markdown-to-rich-text",
            commands: &["index"],
        },
        "unitex" => Port {
            id: "com.tezbar.native.unitex",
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
            "browser-ai" | "claude" | "openai-gpt" | "whisper-dictation" => "0.1.1",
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
                "openai-gpt" => openai_gpt::handle(ctx, command, op, payload, state).await,
                "whisper-dictation" => whisper_dictation::handle(ctx, command, op, payload, state).await,
                "claude" => claude::handle(ctx, command, op, payload, state).await,
                "texts" => texts::handle(ctx, command, op, payload, state).await,
                "browser-ai" => browser_ai::handle(ctx, command, op, payload, state).await,
                "prompt-stash" => prompt_stash::handle(ctx, command, op, payload, state).await,
                "markdown-to-rich-text" => markdown_to_rich_text::handle(ctx, command, op, payload, state).await,
                "unitex" => unitex::handle(ctx, command, op, payload, state).await,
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
