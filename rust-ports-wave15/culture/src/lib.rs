mod quran_quick_insert;
mod bhagavad_gita_quotes;
mod gamaliel;
mod moon_mansions;
mod iching_divination;
mod persian_calendar;
mod united_nations;
mod vade_mecum;
mod nusmods;
mod tategaki;

mod html;
mod shared;
mod tray;

use moon_mansions::Moon;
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
        "quran-quick-insert" => Port {
            id: "com.tezbar.native.quran-quick-insert",
            commands: &["search-quran"],
        },
        "bhagavad-gita-quotes" => Port {
            id: "com.tezbar.native.bhagavad-gita-quotes",
            commands: &["index"],
        },
        "gamaliel" => Port {
            id: "com.tezbar.native.gamaliel",
            commands: &["ask-gamaliel"],
        },
        "moon-mansions" => Port {
            id: "com.tezbar.native.moon-mansions",
            commands: &["info", "menu-bar"],
        },
        "iching-divination" => Port {
            id: "com.tezbar.native.iching-divination",
            commands: &["iching-divination"],
        },
        "persian-calendar" => Port {
            id: "com.tezbar.native.persian-calendar",
            commands: &["persian-calendar", "today-date"],
        },
        "united-nations" => Port {
            id: "com.tezbar.native.united-nations",
            commands: &["un-documents", "un-news", "un-photos", "un-press", "un-site-index"],
        },
        "vade-mecum" => Port {
            id: "com.tezbar.native.vade-mecum",
            commands: &["index"],
        },
        "nusmods" => Port {
            id: "com.tezbar.native.nusmods",
            commands: &["search-nus-courses"],
        },
        "tategaki" => Port {
            id: "com.tezbar.native.tategaki",
            commands: &["japanese-vertical-text"],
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
            if self.0 == "moon-mansions" {
                tray::start::<Moon>(ctx)?;
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "moon-mansions" => tray::activate::<Moon>(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "moon-mansions" => tray::event::<Moon>(ctx, params).await,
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
                "quran-quick-insert" => quran_quick_insert::handle(ctx, command, op, payload, state).await,
                "bhagavad-gita-quotes" => bhagavad_gita_quotes::handle(ctx, command, op, payload, state).await,
                "gamaliel" => gamaliel::handle(ctx, command, op, payload, state).await,
                "moon-mansions" => moon_mansions::handle(ctx, command, op, payload, state).await,
                "iching-divination" => iching_divination::handle(ctx, command, op, payload, state).await,
                "persian-calendar" => persian_calendar::handle(ctx, command, op, payload, state).await,
                "united-nations" => united_nations::handle(ctx, command, op, payload, state).await,
                "vade-mecum" => vade_mecum::handle(ctx, command, op, payload, state).await,
                "nusmods" => nusmods::handle(ctx, command, op, payload, state).await,
                "tategaki" => tategaki::handle(ctx, command, op, payload, state).await,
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
