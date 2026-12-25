mod arxiv;
mod citations;
mod goodreads;
mod image_flow;
mod iptv;
mod pika;
mod s3;
mod shared;
mod sportssync;
mod tabler;
mod tray;

use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tezbar_port_kit::reply;
use tray::Tray;

/// The only menu-bar command of this lane, which is also the name of its menu.
const MENU: &str = "live-scores-menubar";
/// How often its scores are loaded, as in the original.
const PAUSE: Duration = Duration::from_secs(15);

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "goodreads" => Port {
            id: "com.tezbar.native.goodreads",
            commands: &["search-books-page", "search-people-page"],
        },
        "arxiv" => Port {
            id: "com.tezbar.native.arxiv",
            commands: &["index", "select-citation-style"],
        },
        "sportssync" => Port {
            id: "com.tezbar.native.sportssync",
            commands: &["nhl-scores-and-schedule", "nhl-standings", "nhl-tracker", "basketball-scores-and-schedule", "basketball-standings", "basketball-tracker", "football-scores-and-schedule", "football-standings", "football-tracker", "mlb-scores-and-schedule", "mlb-standings", "mlb-tracker", "soccer-scores-and-schedule", "soccer-standings", "soccer-news", "f1-results-and-schedule", "f1-standings", "f1-news", "favorite-team-dashboard", MENU],
        },
        "iptv" => Port {
            id: "com.tezbar.native.iptv",
            commands: &["index"],
        },
        "image-flow" => Port {
            id: "com.tezbar.native.image-flow",
            commands: &["process-image", "process-file", "process-all"],
        },
        "tabler" => Port {
            id: "com.tezbar.native.tabler",
            commands: &["index"],
        },
        "pika" => Port {
            id: "com.tezbar.native.pika",
            commands: &["openFromURL", "openImage"],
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
        let _ = tray.draw(ctx, MENU, sportssync::menu(ctx, &preferences).await).await;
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
                        tray.due(PAUSE).await;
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
                let menu = sportssync::menu(ctx, &preferences).await;
                return self.tray.enable(ctx, MENU, preferences, menu).await;
            }
            if self.has_menu() && op == "extension:run-command" && self.tray.adopt(ctx, MENU, &payload["preferences"]).await {
                redraw(&self.tray, ctx).await;
            }
            let before = reply::before(op, state);
            let result = match self.slug {
                "goodreads" => goodreads::handle(ctx, command, op, payload, state).await,
                "arxiv" => arxiv::handle(ctx, command, op, payload, state).await,
                "sportssync" => sportssync::handle(ctx, command, op, payload, state).await,
                "iptv" => iptv::handle(ctx, command, op, payload, state).await,
                "image-flow" => image_flow::handle(ctx, command, op, payload, state).await,
                "tabler" => tabler::handle(ctx, command, op, payload, state).await,
                "pika" => pika::handle(ctx, command, op, payload, state).await,
                _ => Err("Unknown extension".into()),
            };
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
            let result = sportssync::clicked(ctx, &data).await;
            redraw(&self.tray, ctx).await;
            result
        })
    }
}

pub async fn run(slug: &'static str) -> Result<(), String> {
    let port = port(slug).ok_or("Unknown extension")?;
    sdk::serve(Adapter { slug, port, tray: Arc::default() }).await
}
