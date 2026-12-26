mod kimi;
mod ai_by_vercel;
mod url_editor_pro;
mod smallpdf;
mod moodist;
mod monorepo_manager;
mod time_calculator;
mod kinopio_inbox;
mod azure_icons;
mod chat;
mod kit;
mod qr;
mod stream;
mod task;
mod terminal;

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
        "kimi" => Port {
            id: "com.tezbar.native.kimi",
            commands: &["ask", "saved", "history", "conversation", "model"],
        },
        "ai-by-vercel" => Port {
            id: "com.tezbar.native.ai-by-vercel",
            commands: &["refresh-models", "ask-vercel-ai", "ask-compare-models"],
        },
        "url-editor-pro" => Port {
            id: "com.tezbar.native.url-editor-pro",
            commands: &["url-editor-pro"],
        },
        "smallpdf" => Port {
            id: "com.tezbar.native.smallpdf",
            commands: &["smallpdf-tools"],
        },
        "moodist" => Port {
            id: "com.tezbar.native.moodist",
            commands: &["mix-sounds", "toggle-playback", "menu-bar", "manage-presets", "load-preset", "set-timer", "stop-all"],
        },
        "monorepo-manager" => Port {
            id: "com.tezbar.native.monorepo-manager",
            commands: &["manageMonorepo"],
        },
        "time-calculator" => Port {
            id: "com.tezbar.native.time-calculator",
            commands: &["calculate-time"],
        },
        "kinopio-inbox" => Port {
            id: "com.tezbar.native.kinopio-inbox",
            commands: &["add-card", "open-inbox"],
        },
        "azure-icons" => Port {
            id: "com.tezbar.native.azure-icons",
            commands: &["azure-icons"],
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
            if self.0 == "moodist" {
                moodist::start(ctx)?;
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, _ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "moodist" => moodist::background_activate(params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, _ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "moodist" => moodist::background_event(params).await,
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
                "kimi" => kimi::handle(ctx, command, op, payload, state).await,
                "ai-by-vercel" => ai_by_vercel::handle(ctx, command, op, payload, state).await,
                "url-editor-pro" => url_editor_pro::handle(ctx, command, op, payload, state).await,
                "smallpdf" => smallpdf::handle(ctx, command, op, payload, state).await,
                "moodist" => moodist::handle(ctx, command, op, payload, state).await,
                "monorepo-manager" => monorepo_manager::handle(ctx, command, op, payload, state).await,
                "time-calculator" => time_calculator::handle(ctx, command, op, payload, state).await,
                "kinopio-inbox" => kinopio_inbox::handle(ctx, command, op, payload, state).await,
                "azure-icons" => azure_icons::handle(ctx, command, op, payload, state).await,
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
