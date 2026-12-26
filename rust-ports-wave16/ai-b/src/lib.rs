mod kagi_fastgpt;
mod mem0;
mod openrouter_quick_actions;
mod ai_humanizer;
mod grammaring;
mod fix_language;
mod ai_code_namer;
mod explain_command;
mod tokenizer;
mod cursor_costs;
mod commit_message_generator;
mod ai_text_to_calendar;
mod citation_generator;

mod kit;
mod openai;
mod secrets;
mod task;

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
        "kagi-fastgpt" => Port {
            id: "com.tezbar.native.kagi-fastgpt",
            commands: &["ask"],
        },
        "mem0" => Port {
            id: "com.tezbar.native.mem0",
            commands: &["add-memories", "get-memories", "search-memories"],
        },
        "openrouter-quick-actions" => Port {
            id: "com.tezbar.native.openrouter-quick-actions",
            commands: &["summarize", "proofread", "proofread-no-ui", "custom", "execute"],
        },
        "ai-humanizer" => Port {
            id: "com.tezbar.native.ai-humanizer",
            commands: &["index"],
        },
        "grammaring" => Port {
            id: "com.tezbar.native.grammaring",
            commands: &["fix-fact-text", "fix-fact-text-input"],
        },
        "fix-language" => Port {
            id: "com.tezbar.native.fix-language",
            commands: &["switch-selected-language", "switch-clipboard-language", "fix-language"],
        },
        "ai-code-namer" => Port {
            id: "com.tezbar.native.ai-code-namer",
            commands: &["name-variable", "name-function", "name-class", "name-constant", "name-type", "name-file", "name-module", "name-enum", "name-folder"],
        },
        "explain-command" => Port {
            id: "com.tezbar.native.explain-command",
            commands: &["explain-command"],
        },
        "tokenizer" => Port {
            id: "com.tezbar.native.tokenizer",
            commands: &["tokenizeSelected", "tokenizeClipboard"],
        },
        "cursor-costs" => Port {
            id: "com.tezbar.native.cursor-costs",
            commands: &["cursor-costs-menu", "cursor-costs-list"],
        },
        "commit-message-generator" => Port {
            id: "com.tezbar.native.commit-message-generator",
            commands: &["generate-random-commit-message"],
        },
        "ai-text-to-calendar" => Port {
            id: "com.tezbar.native.ai-text-to-calendar",
            commands: &["ai-text-to-calendar"],
        },
        "citation-generator" => Port {
            id: "com.tezbar.native.citation-generator",
            commands: &["generate-citation"],
        },
        _ => return None,
    })
}

/// The commands without a view. They act once, when they are opened. The app also calls them when
/// it ends their session, and that must not paste, copy or ask anything a second time.
const ACT_ONCE: &[&str] = &[
    "proofread-no-ui",
    "execute",
    "fix-fact-text",
    "switch-selected-language",
    "switch-clipboard-language",
    "tokenizeSelected",
    "tokenizeClipboard",
    "generate-random-commit-message",
    "ai-text-to-calendar",
];

struct Adapter(&'static str, Port);

impl Extension for Adapter {
    fn id(&self) -> &'static str {
        self.1.id
    }

    fn version(&self) -> &'static str {
        match self.0 {
            "ai-text-to-calendar" | "grammaring" | "openrouter-quick-actions" => "0.1.1",
            _ => env!("CARGO_PKG_VERSION"),
        }
    }

    fn commands(&self) -> &'static [&'static str] {
        self.1.commands
    }

    fn initialize<'a>(&'a self, ctx: &'a ExtensionContext) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if self.0 == "cursor-costs" {
                cursor_costs::start(ctx)?;
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, _ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "cursor-costs" => cursor_costs::background_activate(params),
                _ => Err("This extension has no background task".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "cursor-costs" => cursor_costs::background_event(ctx, params).await,
                _ => Err("This extension has no tray item".into()),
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
            if op != "extension:run-command" && ACT_ONCE.contains(&command) {
                return Ok(sdk::unchanged());
            }
            let before = reply::before(op, state);
            let result = match self.0 {
                "kagi-fastgpt" => kagi_fastgpt::handle(ctx, command, op, payload, state).await,
                "mem0" => mem0::handle(ctx, command, op, payload, state).await,
                "openrouter-quick-actions" => openrouter_quick_actions::handle(ctx, command, op, payload, state).await,
                "ai-humanizer" => ai_humanizer::handle(ctx, command, op, payload, state).await,
                "grammaring" => grammaring::handle(ctx, command, op, payload, state).await,
                "fix-language" => fix_language::handle(ctx, command, op, payload, state).await,
                "ai-code-namer" => ai_code_namer::handle(ctx, command, op, payload, state).await,
                "explain-command" => explain_command::handle(ctx, command, op, payload, state).await,
                "tokenizer" => tokenizer::handle(ctx, command, op, payload, state).await,
                "cursor-costs" => cursor_costs::handle(ctx, command, op, payload, state).await,
                "commit-message-generator" => commit_message_generator::handle(ctx, command, op, payload, state).await,
                "ai-text-to-calendar" => ai_text_to_calendar::handle(ctx, command, op, payload, state).await,
                "citation-generator" => citation_generator::handle(ctx, command, op, payload, state).await,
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
