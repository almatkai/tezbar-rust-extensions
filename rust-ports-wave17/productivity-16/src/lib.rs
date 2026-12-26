mod arabic_keyboard;
mod beeminder;
mod bibmanager;
mod chronometer;
mod dates;
mod go_links;
mod heptabase;
mod incident_io;
mod kit;
mod mail_to_self;
mod net;
mod pangu_for_raycast;
mod penflow_ai;
mod raycast_translate_ge;
mod readeck;
mod secrets;
mod smtp;
mod tasknotes;
mod tray;

use incident_io::Live;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tezbar_port_kit::reply;

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "penflow-ai" => Port {
            id: "com.tezbar.native.penflow-ai",
            commands: &["index"],
        },
        "pangu-for-raycast" => Port {
            id: "com.tezbar.native.pangu-for-raycast",
            commands: &["pangu"],
        },
        "tasknotes" => Port {
            id: "com.tezbar.native.tasknotes",
            commands: &["quick-add-task", "switch-default-vault", "search-tasks", "show-agenda", "create-task"],
        },
        "raycast-translate-ge" => Port {
            id: "com.tezbar.native.raycast-translate-ge",
            commands: &["index"],
        },
        "incident-io" => Port {
            id: "com.tezbar.native.incident-io",
            commands: &["incident", "oncall", "live-incidents", "ai-incident-search"],
        },
        "heptabase" => Port {
            id: "com.tezbar.native.heptabase",
            commands: &["append-to-journal", "create-heptabase-card", "search-heptabase", "get-journal-range", "search-whiteboards", "review-journals"],
        },
        "readeck" => Port {
            id: "com.tezbar.native.readeck",
            commands: &["search", "add"],
        },
        "chronometer" => Port {
            id: "com.tezbar.native.chronometer",
            commands: &["index", "start-chrono", "stop-chrono", "lap-chrono"],
        },
        "arabic-keyboard" => Port {
            id: "com.tezbar.native.arabic-keyboard",
            commands: &["index"],
        },
        "beeminder" => Port {
            id: "com.tezbar.native.beeminder",
            commands: &["beeminder"],
        },
        "bibmanager" => Port {
            id: "com.tezbar.native.bibmanager",
            commands: &["index"],
        },
        "go-links" => Port {
            id: "com.tezbar.native.go-links",
            commands: &["go"],
        },
        "mail-to-self" => Port {
            id: "com.tezbar.native.mail-to-self",
            commands: &["send-mail"],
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
            if self.0 == "incident-io" {
                tray::start::<Live>(ctx)?;
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "incident-io" => tray::activate::<Live>(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "incident-io" => tray::event::<Live>(ctx, params).await,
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
                "penflow-ai" => penflow_ai::handle(ctx, command, op, payload, state).await,
                "pangu-for-raycast" => pangu_for_raycast::handle(ctx, command, op, payload, state).await,
                "tasknotes" => tasknotes::handle(ctx, command, op, payload, state).await,
                "raycast-translate-ge" => raycast_translate_ge::handle(ctx, command, op, payload, state).await,
                "incident-io" => incident_io::handle(ctx, command, op, payload, state).await,
                "heptabase" => heptabase::handle(ctx, command, op, payload, state).await,
                "readeck" => readeck::handle(ctx, command, op, payload, state).await,
                "chronometer" => chronometer::handle(ctx, command, op, payload, state).await,
                "arabic-keyboard" => arabic_keyboard::handle(ctx, command, op, payload, state).await,
                "beeminder" => beeminder::handle(ctx, command, op, payload, state).await,
                "bibmanager" => bibmanager::handle(ctx, command, op, payload, state).await,
                "go-links" => go_links::handle(ctx, command, op, payload, state).await,
                "mail-to-self" => mail_to_self::handle(ctx, command, op, payload, state).await,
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
