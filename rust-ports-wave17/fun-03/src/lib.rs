mod slowed_reverb;
mod tails;
mod chuck_norris_facts;
mod ai_agency;
mod claude_artifacts;
mod learning_snacks;
mod designer_excuses;
mod files;
mod kit;
mod secrets;
mod tray;

use serde_json::{json, Value};
use tails::Credits;
use tezbar_port_kit::reply;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "slowed-reverb" => Port {
            id: "com.tezbar.native.slowed-reverb",
            commands: &["generate-slowed", "generate-reverb", "generate-slowed-reverb", "generate-nightcore", "process-audio"],
        },
        "tails" => Port {
            id: "com.tezbar.native.tails",
            commands: &["download-media", "download-history", "quick-download", "menu-bar"],
        },
        "chuck-norris-facts" => Port {
            id: "com.tezbar.native.chuck-norris-facts",
            commands: &["chuck-norris-facts"],
        },
        "ai-agency" => Port {
            id: "com.tezbar.native.ai-agency",
            commands: &["ai-agency", "refresh-agents"],
        },
        "claude-artifacts" => Port {
            id: "com.tezbar.native.claude-artifacts",
            commands: &["search-artifacts", "doctor"],
        },
        "learning-snacks" => Port {
            id: "com.tezbar.native.learning-snacks",
            commands: &["learning-snacks"],
        },
        "designer-excuses" => Port {
            id: "com.tezbar.native.designer-excuses",
            commands: &["designer-excuses"],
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
            if self.0 == "tails" {
                tray::start::<Credits>(ctx)?;
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "tails" => tray::activate::<Credits>(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "tails" => tray::event::<Credits>(ctx, params).await,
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
                "slowed-reverb" => slowed_reverb::handle(ctx, command, op, payload, state).await,
                "tails" => tails::handle(ctx, command, op, payload, state).await,
                "chuck-norris-facts" => chuck_norris_facts::handle(ctx, command, op, payload, state).await,
                "ai-agency" => ai_agency::handle(ctx, command, op, payload, state).await,
                "claude-artifacts" => claude_artifacts::handle(ctx, command, op, payload, state).await,
                "learning-snacks" => learning_snacks::handle(ctx, command, op, payload, state).await,
                "designer-excuses" => designer_excuses::handle(ctx, command, op, payload, state).await,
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
