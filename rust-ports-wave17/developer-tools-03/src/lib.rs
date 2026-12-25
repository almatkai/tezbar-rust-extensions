mod claude_code_config_switcher;
mod code_stash;
mod kit;
mod let_me_google_that;
mod nuxt;
mod raycast_svg64;
mod snippetsurfer;
mod sourcegraph;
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
        "sourcegraph" => Port {
            id: "com.tezbar.native.sourcegraph",
            commands: &[
                "deepSearchInstance",
                "deepSearchConversationsInstance",
                "searchInstance",
                "searchHistoryInstance",
                "notificationsInstance",
                "notificationsMenuBarInstance",
                "manageBatchChangesInstance",
                "searchDotCom",
                "searchHistoryDotCom",
            ],
        },
        "code-stash" => Port {
            id: "com.tezbar.native.code-stash",
            commands: &["index"],
        },
        "snippetsurfer" => Port {
            id: "com.tezbar.native.snippetsurfer",
            commands: &["search-snippets"],
        },
        "claude-code-config-switcher" => Port {
            id: "com.tezbar.native.claude-code-config-switcher",
            commands: &["index", "switch-profile", "manage-mcp"],
        },
        "nuxt" => Port {
            id: "com.tezbar.native.nuxt",
            commands: &["search-component-theme", "search-components", "search-modules", "search-nuxt-docs", "quick-create", "nuxt-dev-server"],
        },
        "raycast-svg64" => Port {
            id: "com.tezbar.native.raycast-svg64",
            commands: &["encode-svg-from-text", "encode-svg-from-file"],
        },
        "let-me-google-that" => Port {
            id: "com.tezbar.native.let-me-google-that",
            commands: &["index"],
        },
        _ => return None,
    })
}

/// The menu-bar command of an extension, which is also the name of its menu, and how often the
/// menu is brought up to date.
fn menu_of(slug: &str) -> Option<(&'static str, Duration)> {
    match slug {
        "sourcegraph" => Some((sourcegraph::MENU, Duration::from_secs(300))),
        "nuxt" => Some((nuxt::MENU, Duration::from_secs(30))),
        _ => None,
    }
}

/// The present menu. It always exists: a problem is shown as an entry.
async fn menu(slug: &str, ctx: &ExtensionContext, preferences: &Value) -> Menu {
    match slug {
        "sourcegraph" => sourcegraph::menu(ctx, preferences).await,
        _ => nuxt::menu().await,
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
            "sourcegraph" => sourcegraph::handle(ctx, command, op, payload, state).await,
            "code-stash" => code_stash::handle(ctx, command, op, payload, state).await,
            "snippetsurfer" => snippetsurfer::handle(ctx, command, op, payload, state).await,
            "claude-code-config-switcher" => claude_code_config_switcher::handle(ctx, command, op, payload, state).await,
            "nuxt" => nuxt::handle(ctx, command, op, payload, state).await,
            "raycast-svg64" => raycast_svg64::handle(ctx, command, op, payload, state).await,
            "let-me-google-that" => let_me_google_that::handle(ctx, command, op, payload, state).await,
            _ => Err("Unknown extension".into()),
        }
    }
}

impl Extension for Adapter {
    fn id(&self) -> &'static str {
        self.port.id
    }

    fn version(&self) -> &'static str {
        match self.slug {
            "code-stash" | "nuxt" | "snippetsurfer" | "sourcegraph" => "0.1.1",
            _ => env!("CARGO_PKG_VERSION"),
        }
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
                self.tray.learn(ctx, &payload["preferences"], sourcegraph::MENU_SETTINGS).await;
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
            let mut result = Ok(json!(true));
            if let Some(address) = data["open"].as_str() {
                result = ui::open_url(ctx, address).await;
            } else if data["tray"].is_null() {
                let preferences = self.tray.preferences().await.unwrap_or_default();
                result = match self.slug {
                    "sourcegraph" => sourcegraph::clicked(ctx, &preferences, &data).await,
                    _ => nuxt::clicked(ctx, &data).await,
                };
            }
            redraw(self.slug, key, &self.tray, ctx).await;
            result
        })
    }
}

pub async fn run(slug: &'static str) -> Result<(), String> {
    let port = port(slug).ok_or("Unknown extension")?;
    sdk::serve(Adapter { slug, port, tray: Arc::default() }).await
}
