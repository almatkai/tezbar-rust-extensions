mod ai_gen;
mod fetch_youtube_transcript;
mod icons8;
mod jira_search_self_hosted;
mod memorable_generate_password;
mod net;
mod obsidian_tasks;
mod passphrase_generator;
mod pictures;
mod pixabay;
mod random_email;
mod secrets;
mod shared;
mod slackmojis;
mod tray;
mod two_factor_authentication_code_generator;
mod words;
mod youtube_thumbnail;

use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tezbar_port_kit::reply;
use tray::Tray;

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

/// The only menu-bar command of this lane, which is also the name of its menu.
const MENU: &str = "menubar-item";

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "ai-gen" => Port {
            id: "com.tezbar.native.ai-gen",
            commands: &["createImage", "createImageVariation", "createImageEdit", "completeText"],
        },
        "youtube-thumbnail" => Port {
            id: "com.tezbar.native.youtube-thumbnail",
            commands: &["get-thumbnail"],
        },
        "fetch-youtube-transcript" => Port {
            id: "com.tezbar.native.fetch-youtube-transcript",
            commands: &["fetch-youtube-transcript"],
        },
        "two-factor-authentication-code-generator" => Port {
            id: "com.tezbar.native.two-factor-authentication-code-generator",
            commands: &["index", "backup", "restore"],
        },
        "obsidian-tasks" => Port {
            id: "com.tezbar.native.obsidian-tasks",
            commands: &["list-tasks", "add-task", "quick-add-task", "edit-task", "mark-done", MENU],
        },
        "memorable-generate-password" => Port {
            id: "com.tezbar.native.memorable-generate-password",
            commands: &["index"],
        },
        "slackmojis" => Port {
            id: "com.tezbar.native.slackmojis",
            commands: &["slackmojis-search"],
        },
        "passphrase-generator" => Port {
            id: "com.tezbar.native.passphrase-generator",
            commands: &["strength", "length"],
        },
        "icons8" => Port {
            id: "com.tezbar.native.icons8",
            commands: &["search-icons"],
        },
        "pixabay" => Port {
            id: "com.tezbar.native.pixabay",
            commands: &["searchimages", "searchvideos"],
        },
        "jira-search-self-hosted" => Port {
            id: "com.tezbar.native.jira-search-self-hosted",
            commands: &["issue", "open-issues", "board", "project"],
        },
        "random-email" => Port {
            id: "com.tezbar.native.random-email",
            commands: &["generate-copy", "generate-paste"],
        },
        _ => return None,
    })
}

struct Adapter {
    slug: &'static str,
    port: Port,
    tray: Arc<Tray>,
}

impl Adapter {
    fn has_menu(&self) -> bool {
        self.port.commands.contains(&MENU)
    }
}

async fn redraw(tray: &Tray, ctx: &ExtensionContext) {
    if let Some(preferences) = tray.preferences().await {
        // A failed drawing is repeated at the next turn.
        let _ = tray.draw(ctx, MENU, obsidian_tasks::menu(&preferences).await).await;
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
            if self.has_menu() {
                let (tray, context) = (self.tray.clone(), ctx.clone());
                ctx.spawn(async move {
                    loop {
                        tray.due(obsidian_tasks::pause).await;
                        let _ = tokio::time::timeout(Duration::from_secs(50), redraw(&tray, &context)).await;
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
            if command == MENU {
                if op != "extension:run-command" {
                    return Ok(sdk::unchanged());
                }
                let preferences = payload["preferences"].clone();
                let menu = obsidian_tasks::menu(&preferences).await;
                return self.tray.enable(ctx, MENU, preferences, menu).await;
            }
            let before = reply::before(op, state);
            let result = match self.slug {
                "ai-gen" => ai_gen::handle(ctx, command, op, payload, state).await,
                "youtube-thumbnail" => youtube_thumbnail::handle(ctx, op, payload, state).await,
                "fetch-youtube-transcript" => fetch_youtube_transcript::handle(ctx, op, payload).await,
                "two-factor-authentication-code-generator" => {
                    two_factor_authentication_code_generator::handle(ctx, command, op, payload, state).await
                }
                "obsidian-tasks" => obsidian_tasks::handle(ctx, command, op, payload, state).await,
                "memorable-generate-password" => memorable_generate_password::handle(ctx, op, payload, state).await,
                "slackmojis" => slackmojis::handle(ctx, op, payload, state).await,
                "passphrase-generator" => passphrase_generator::handle(ctx, command, op, payload, state).await,
                "icons8" => icons8::handle(ctx, op, payload, state).await,
                "pixabay" => pixabay::handle(ctx, command, op, payload, state).await,
                "jira-search-self-hosted" => jira_search_self_hosted::handle(ctx, command, op, payload, state).await,
                "random-email" => random_email::handle(ctx, command, op, payload).await,
                _ => Err("Unknown extension".into()),
            };
            if self.has_menu() && matches!(op, "extension:run-command" | "extension:invoke-action") {
                self.tray.adopt(ctx, MENU, &payload["preferences"]).await;
                redraw(&self.tray, ctx).await;
            }
            reply::settle(before, state, result)
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if !self.has_menu() || params["key"] != MENU {
                return Err("Unknown background task".into());
            }
            self.tray.restore(ctx, MENU, params["data"].clone()).await?;
            redraw(&self.tray, ctx).await;
            Ok(json!(true))
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if !self.has_menu() {
                return Err("This extension has no menu".into());
            }
            let data = self.tray.clicked(MENU, params).await?;
            if data["verb"] == "hide" {
                return self.tray.disable(ctx, MENU).await;
            }
            let preferences = self.tray.preferences().await.unwrap_or_default();
            let result = obsidian_tasks::clicked(ctx, &preferences, &data).await;
            redraw(&self.tray, ctx).await;
            result
        })
    }
}

pub async fn run(slug: &'static str) -> Result<(), String> {
    let port = port(slug).ok_or("Unknown extension")?;
    sdk::serve(Adapter { slug, port, tray: Arc::default() }).await
}
