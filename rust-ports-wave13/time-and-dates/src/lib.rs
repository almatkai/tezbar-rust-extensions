mod adhan_time;
mod clock;
mod kit;
mod remember_the_date;
mod team_time;
mod timezone_buddy;
mod tray;
mod upcoming_holidays;

use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tezbar_port_kit::reply;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tray::{Menu, Tray};

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
    /// The menu-bar command, which is also the name of its menu.
    menu: Option<&'static str>,
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "timezone-buddy" => Port {
            id: "com.tezbar.native.timezone-buddy",
            commands: &["timezone-buddy", "timezone-buddy-menubar"],
            menu: Some("timezone-buddy-menubar"),
        },
        "team-time" => Port {
            id: "com.tezbar.native.team-time",
            commands: &["manageTimeZones", "editTimeZoneLabel", "teamTimeOverview", "teamTimeMenuBar"],
            menu: Some("teamTimeMenuBar"),
        },
        "upcoming-holidays" => Port {
            id: "com.tezbar.native.upcoming-holidays",
            commands: &["index"],
            menu: None,
        },
        "adhan-time" => Port {
            id: "com.tezbar.native.adhan-time",
            commands: &["adhan-search", "adhan"],
            menu: Some("adhan"),
        },
        "remember-the-date" => Port {
            id: "com.tezbar.native.remember-the-date",
            commands: &["index", "list", "menu-bar", "up-next"],
            menu: Some("menu-bar"),
        },
        _ => return None,
    })
}

struct Adapter {
    slug: &'static str,
    port: Port,
    tray: Arc<Tray>,
}

/// The present menu. It always exists: a problem is shown as an entry.
async fn menu(slug: &str, ctx: &ExtensionContext, preferences: &Value) -> Menu {
    match slug {
        "timezone-buddy" => timezone_buddy::menu(ctx).await,
        "team-time" => team_time::menu(ctx, preferences).await,
        "adhan-time" => adhan_time::menu(ctx, preferences).await,
        "remember-the-date" => remember_the_date::menu(ctx, preferences).await,
        _ => Menu::default(),
    }
}

async fn redraw(slug: &str, key: &str, tray: &Tray, ctx: &ExtensionContext) {
    if let Some(preferences) = tray.preferences().await {
        let menu = menu(slug, ctx, &preferences).await;
        // A failed drawing is repeated at the next minute.
        let _ = tray.draw(ctx, key, menu).await;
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
            if let Some(key) = self.port.menu {
                let (slug, tray, context) = (self.slug, self.tray.clone(), ctx.clone());
                ctx.spawn(async move {
                    loop {
                        tray.due().await;
                        let _ = tokio::time::timeout(
                            Duration::from_secs(50),
                            redraw(slug, key, &tray, &context),
                        )
                        .await;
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
            if self.port.menu == Some(command) {
                if op != "extension:run-command" {
                    return Ok(sdk::unchanged());
                }
                let preferences = payload["preferences"].clone();
                let menu = menu(self.slug, ctx, &preferences).await;
                return self.tray.enable(ctx, command, preferences, menu).await;
            }
            let before = reply::before(op, state);
            let result = match self.slug {
                "timezone-buddy" => timezone_buddy::handle(ctx, op, payload, state).await,
                "team-time" => team_time::handle(ctx, command, op, payload, state).await,
                "upcoming-holidays" => upcoming_holidays::handle(ctx, op, payload, state).await,
                "adhan-time" => adhan_time::handle(ctx, op, payload, state).await,
                "remember-the-date" => remember_the_date::handle(ctx, command, op, payload, state).await,
                _ => Err("Unknown extension".into()),
            };
            if let Some(key) = self.port.menu {
                if matches!(op, "extension:run-command" | "extension:invoke-action") {
                    self.tray.adopt(ctx, key, &payload["preferences"]).await;
                    redraw(self.slug, key, &self.tray, ctx).await;
                }
            }
            reply::settle(before, state, result)
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            let key = self.port.menu.filter(|key| params["key"] == *key).ok_or("Unknown background task")?;
            self.tray.restore(ctx, key, params["data"].clone()).await?;
            redraw(self.slug, key, &self.tray, ctx).await;
            Ok(json!(true))
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            let key = self.port.menu.ok_or("This extension has no menu")?;
            let data = self.tray.clicked(key, params).await?;
            match data["tray"].as_str() {
                Some("hide") => return self.tray.disable(ctx, key).await,
                Some("settings") => return kit::open_settings(ctx).await,
                _ => {}
            }
            if let Some(text) = data["copy"].as_str() {
                sdk::copy(ctx, text).await?;
            }
            if let Some(signature) = data["primary"].as_str() {
                team_time::set_primary(ctx, signature).await?;
                redraw(self.slug, key, &self.tray, ctx).await;
            }
            Ok(sdk::unchanged())
        })
    }
}

pub async fn run(slug: &'static str) -> Result<(), String> {
    let port = port(slug).ok_or("Unknown extension")?;
    sdk::serve(Adapter { slug, port, tray: Arc::default() }).await
}