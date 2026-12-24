mod astro;
mod clock;
mod kit;
mod life_progress;
mod metronome;
mod moon_phrase;
mod numpad;
mod sun_moon_times;
mod time_converter;
mod time_logger;
mod time_teller;
mod time_until_i_do;
mod tray;
mod unix_timestamp_converter;
mod vat_calculator;
mod week_number;
mod when;
mod work_time_countdown;
mod zones;

use clock::Now;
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
        "work-time-countdown" => Port {
            id: "com.tezbar.native.work-time-countdown",
            commands: &["index"],
            menu: Some("index"),
        },
        "time-until-i-do" => Port {
            id: "com.tezbar.native.time-until-i-do",
            commands: &["index"],
            menu: None,
        },
        "time-converter" => Port {
            id: "com.tezbar.native.time-converter",
            commands: &["convert"],
            menu: None,
        },
        "unix-timestamp-converter" => Port {
            id: "com.tezbar.native.unix-timestamp-converter",
            commands: &["convert-timestamp", "generate-timestamp"],
            menu: None,
        },
        "week-number" => Port {
            id: "com.tezbar.native.week-number",
            commands: &["week-number", "find-week-number"],
            menu: Some("week-number"),
        },
        "time-teller" => Port {
            id: "com.tezbar.native.time-teller",
            commands: &["index"],
            menu: None,
        },
        "time-logger" => Port {
            id: "com.tezbar.native.time-logger",
            commands: &["gcalTimeLogger"],
            menu: None,
        },
        "life-progress" => Port {
            id: "com.tezbar.native.life-progress",
            commands: &["life-progress", "life-progress-menubar"],
            menu: Some("life-progress-menubar"),
        },
        "moon-phrase" => Port {
            id: "com.tezbar.native.moon-phrase",
            commands: &["info", "menu-bar"],
            menu: Some("menu-bar"),
        },
        "sun-moon-times" => Port {
            id: "com.tezbar.native.sun-moon-times",
            commands: &["index"],
            menu: None,
        },
        "metronome" => Port {
            id: "com.tezbar.native.metronome",
            commands: &["index"],
            menu: None,
        },
        "numpad" => Port {
            id: "com.tezbar.native.numpad",
            commands: &["index"],
            menu: None,
        },
        "vat-calculator" => Port {
            id: "com.tezbar.native.vat-calculator",
            commands: &["vat", "noview", "noviewnet"],
            menu: None,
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
    let now = Now::read();
    match slug {
        "work-time-countdown" => work_time_countdown::menu(preferences, now),
        "week-number" => week_number::menu(preferences, now),
        "life-progress" => life_progress::menu(ctx, preferences, now).await,
        "moon-phrase" => moon_phrase::menu(now),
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
                "life-progress" => life_progress::handle(ctx, op, payload, state).await,
                "metronome" => metronome::handle(ctx, op, payload, state).await,
                "moon-phrase" => moon_phrase::handle(ctx, op, payload, state).await,
                "numpad" => numpad::handle(ctx, op, payload, state).await,
                "sun-moon-times" => sun_moon_times::handle(ctx, op, payload, state).await,
                "time-converter" => time_converter::handle(ctx, op, payload, state).await,
                "time-logger" => time_logger::handle(ctx, op, payload, state).await,
                "time-teller" => time_teller::handle(ctx, op, payload, state).await,
                "time-until-i-do" => time_until_i_do::handle(ctx, op, payload, state).await,
                "unix-timestamp-converter" => unix_timestamp_converter::handle(ctx, command, op, payload, state).await,
                "vat-calculator" => vat_calculator::handle(ctx, command, op, payload, state).await,
                "week-number" => week_number::handle(ctx, op, payload, state).await,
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
            Ok(sdk::unchanged())
        })
    }
}

pub async fn run(slug: &'static str) -> Result<(), String> {
    let port = port(slug).ok_or("Unknown extension")?;
    sdk::serve(Adapter { slug, port, tray: Arc::default() }).await
}