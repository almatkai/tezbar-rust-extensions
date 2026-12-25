mod gateway;
mod google;
mod kit;
mod openai;
mod player;
mod secrets;
mod speech;
mod stream;
mod talk;
mod task;

mod groq;
mod openclaw;
mod read_ai;
mod elevenlabs_tts;
mod tl_dr_ai_summary_tool;
mod note_in_google_doc;
mod parse;
mod openai_speak;
mod chatgpt_search;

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
        "groq" => Port {
            id: "com.tezbar.native.groq",
            commands: &["aiChat", "summarize", "grammar", "shorter", "longer", "improve", "ask", "coding", "casual", "synonyms", "professional", "custom", "translate", "taskBreakdown"],
        },
        "openclaw" => Port {
            id: "com.tezbar.native.openclaw",
            commands: &["local-gateway", "control-center", "ask", "chat", "clipboard", "selected-text", "status", "open-webchat"],
        },
        "read-ai" => Port {
            id: "com.tezbar.native.read-ai",
            commands: &["read-selected-text-audio-only", "read-selected-text-script", "read-clipboard-image"],
        },
        "elevenlabs-tts" => Port {
            id: "com.tezbar.native.elevenlabs-tts",
            commands: &["speak-selected", "speak-copied", "stop-speaking"],
        },
        "tl-dr-ai-summary-tool" => Port {
            id: "com.tezbar.native.tl-dr-ai-summary-tool",
            commands: &["index"],
        },
        "note-in-google-doc" => Port {
            id: "com.tezbar.native.note-in-google-doc",
            commands: &["index"],
        },
        "parse" => Port {
            id: "com.tezbar.native.parse",
            commands: &["index"],
        },
        "openai-speak" => Port {
            id: "com.tezbar.native.openai-speak",
            commands: &["index"],
        },
        "chatgpt-search" => Port {
            id: "com.tezbar.native.chatgpt-search",
            commands: &["chatgpt-search"],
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
            "groq" => "0.1.1",
            _ => env!("CARGO_PKG_VERSION"),
        }
    }

    fn commands(&self) -> &'static [&'static str] {
        self.1.commands
    }

    fn initialize<'a>(&'a self, ctx: &'a ExtensionContext) -> BoxFuture<'a, CoreResult> {
        speech::set_root(Some(ctx));
        Box::pin(async { Ok(json!({"ready": true})) })
    }

    fn shutdown<'a>(&'a self, _ctx: &'a ExtensionContext) -> BoxFuture<'a, CoreResult> {
        Box::pin(async {
            speech::set_root(None);
            Ok(json!({}))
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
                "groq" => groq::handle(ctx, command, op, payload, state).await,
                "openclaw" => openclaw::handle(ctx, command, op, payload, state).await,
                "read-ai" => read_ai::handle(ctx, command, op, payload, state).await,
                "elevenlabs-tts" => elevenlabs_tts::handle(ctx, command, op, payload, state).await,
                "tl-dr-ai-summary-tool" => tl_dr_ai_summary_tool::handle(ctx, command, op, payload, state).await,
                "note-in-google-doc" => note_in_google_doc::handle(ctx, command, op, payload, state).await,
                "parse" => parse::handle(ctx, command, op, payload, state).await,
                "openai-speak" => openai_speak::handle(ctx, command, op, payload, state).await,
                "chatgpt-search" => chatgpt_search::handle(ctx, command, op, payload, state).await,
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
