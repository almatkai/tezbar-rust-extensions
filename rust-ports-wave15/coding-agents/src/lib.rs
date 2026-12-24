mod ai_usage_tracker;
mod backlog_md_manager;
mod chats;
mod commandcode_ai;
mod cursor_agents;
mod detached;
mod gomander;
mod hermes_agent;
mod is_agentic;
mod kit;
mod opencode;
mod opencodex_usage;
mod ray_code;
mod stream;
mod tray;
mod vault;

use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tezbar_port_kit::{reply, ui};
use tray::{Menu, Tray};
#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "opencode" => Port {
            id: "com.tezbar.native.opencode",
            commands: &["refresh-models"],
        },
        "opencodex-usage" => Port {
            id: "com.tezbar.native.opencodex-usage",
            commands: &["provider-usage", "usage-menu-bar", "usage-stats"],
        },
        "ai-usage-tracker" => Port {
            id: "com.tezbar.native.ai-usage-tracker",
            commands: &["track-ai-usage"],
        },
        "commandcode-ai" => Port {
            id: "com.tezbar.native.commandcode-ai",
            commands: &["ask-commandcode-ai", "refresh-models"],
        },
        "hermes-agent" => Port {
            id: "com.tezbar.native.hermes-agent",
            commands: &["ask", "chat", "clipboard", "selected-text", "status", "open-webchat"],
        },
        "cursor-agents" => Port {
            id: "com.tezbar.native.cursor-agents",
            commands: &["launch-agent", "list-agents", "menu-bar"],
        },
        "gomander" => Port {
            id: "com.tezbar.native.gomander",
            commands: &["manage-command-group", "manage-command"],
        },
        "ray-code" => Port {
            id: "com.tezbar.native.ray-code",
            commands: &["get-started"],
        },
        "is-agentic" => Port {
            id: "com.tezbar.native.is-agentic",
            commands: &["check-is-agentic", "view-history"],
        },
        "backlog-md-manager" => Port {
            id: "com.tezbar.native.backlog-md-manager",
            commands: &["list-tasks", "create-task", "search-tasks"],
        },
        _ => return None,
    })
}

/// The menu-bar command of an extension, which is also the name of its menu, and how often the
/// menu is brought up to date.
fn menu_of(slug: &str) -> Option<(&'static str, Duration)> {
    match slug {
        "opencodex-usage" => Some((opencodex_usage::MENU, Duration::from_secs(600))),
        "cursor-agents" => Some((cursor_agents::MENU, Duration::from_secs(300))),
        _ => None,
    }
}

/// The present menu. It always exists: a problem is shown as an entry.
async fn menu(slug: &str, ctx: &ExtensionContext, preferences: &Value) -> Menu {
    match slug {
        "opencodex-usage" => opencodex_usage::menu(preferences).await,
        _ => cursor_agents::menu(ctx, preferences).await,
    }
}

async fn redraw(slug: &str, key: &str, tray: &Tray, ctx: &ExtensionContext) {
    if let Some(preferences) = tray.preferences().await {
        let menu = menu(slug, ctx, &preferences).await;
        // A failed drawing is repeated at the next interval.
        let _ = tray.draw(ctx, key, menu).await;
    }
}

struct Adapter {
    slug: &'static str,
    port: Port,
    tray: Arc<Tray>,
}

impl Adapter {
    async fn session(&self, ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
        match self.slug {
            "opencode" => opencode::handle(ctx, command, op, payload, state).await,
            "opencodex-usage" => opencodex_usage::handle(ctx, command, op, payload, state).await,
            "ai-usage-tracker" => ai_usage_tracker::handle(ctx, command, op, payload, state).await,
            "commandcode-ai" => commandcode_ai::handle(ctx, command, op, payload, state).await,
            "hermes-agent" => hermes_agent::handle(ctx, command, op, payload, state).await,
            "cursor-agents" => cursor_agents::handle(ctx, command, op, payload, state).await,
            "gomander" => gomander::handle(ctx, command, op, payload, state).await,
            "ray-code" => ray_code::handle(ctx, command, op, payload, state).await,
            "is-agentic" => is_agentic::handle(ctx, command, op, payload, state).await,
            "backlog-md-manager" => backlog_md_manager::handle(ctx, command, op, payload, state).await,
            _ => Err("Unknown extension".into()),
        }
    }
}

impl Extension for Adapter {
    fn id(&self) -> &'static str {
        self.port.id
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        self.port.commands
    }

    fn initialize<'a>(&'a self, ctx: &'a ExtensionContext) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if let Some((key, every)) = menu_of(self.slug) {
                let (slug, tray, context) = (self.slug, self.tray.clone(), ctx.clone());
                ctx.spawn(async move {
                    loop {
                        tray.due(every).await;
                        let work = redraw(slug, key, &tray, &context);
                        let _ = tokio::time::timeout(Duration::from_secs(50), work).await;
                    }
                })?;
            }
            Ok(json!({"ready": true}))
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
            let own = menu_of(self.slug).map(|(key, _)| key);
            if own == Some(command) {
                if op != "extension:run-command" {
                    return Ok(sdk::unchanged());
                }
                let preferences = payload["preferences"].clone();
                let menu = menu(self.slug, ctx, &preferences).await;
                return self.tray.enable(ctx, command, preferences, menu).await;
            }
            if own.is_some() && op == "extension:run-command" {
                self.tray.learn(ctx, &payload["preferences"], opencodex_usage::MENU_SETTINGS).await;
            }
            let before = reply::before(op, state);
            let result = self.session(ctx, command, op, payload, state).await;
            reply::settle(before, state, result)
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            let (key, _) = menu_of(self.slug).filter(|(key, _)| params["key"] == *key).ok_or("Unknown background task")?;
            self.tray.restore(ctx, key).await?;
            redraw(self.slug, key, &self.tray, ctx).await;
            Ok(json!(true))
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            let (key, _) = menu_of(self.slug).ok_or("This extension has no menu")?;
            let data = self.tray.clicked(key, params).await?;
            match ui::text(&data, "tray") {
                "hide" => return self.tray.disable(ctx, key).await,
                "settings" => return kit::settings(ctx).await,
                _ => {}
            }
            if let Some(address) = data["open"].as_str() {
                ui::open_url(ctx, address).await?;
            }
            if self.slug == "cursor-agents" {
                cursor_agents::mark_seen(ctx).await;
            }
            redraw(self.slug, key, &self.tray, ctx).await;
            Ok(json!(true))
        })
    }
}

pub async fn run(slug: &'static str) -> Result<(), String> {
    let port = port(slug).ok_or("Unknown extension")?;
    sdk::serve(Adapter { slug, port, tray: Arc::default() }).await
}