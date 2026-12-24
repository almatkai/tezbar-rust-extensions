mod html_text;
mod kit;
mod tray;
mod vault;

mod bamboohr;
mod clockodo;
mod timely;
mod teamwork;
mod twenty;
mod featurebase;
mod tally;
mod formizee;
mod youform;
mod apify;

use serde_json::{json, Value};
use teamwork::Timers;
use tezbar_port_kit::reply;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "bamboohr" => Port {
            id: "com.tezbar.native.bamboohr",
            commands: &["outToday", "index", "ptoCalculator", "upcomingPto"],
        },
        "clockodo" => Port {
            id: "com.tezbar.native.clockodo",
            commands: &["start-clock", "stop-clock", "get-recent-entries", "week-overview", "open-reports", "open-my-timetable", "open-my-report", "clear-caches"],
        },
        "timely" => Port {
            id: "com.tezbar.native.timely",
            commands: &["timely", "create-project"],
        },
        "teamwork" => Port {
            id: "com.tezbar.native.teamwork",
            commands: &["search-tasks", "timer-menu-bar", "pause-timer", "resume-timer", "stop-timer"],
        },
        "twenty" => Port {
            id: "com.tezbar.native.twenty",
            commands: &["create-object-record"],
        },
        "featurebase" => Port {
            id: "com.tezbar.native.featurebase",
            commands: &["manage-changelogs", "manage-help-center", "manage-feedback", "manage-users"],
        },
        "tally" => Port {
            id: "com.tezbar.native.tally",
            commands: &["forms", "workspaces"],
        },
        "formizee" => Port {
            id: "com.tezbar.native.formizee",
            commands: &["search-forms", "search-keys"],
        },
        "youform" => Port {
            id: "com.tezbar.native.youform",
            commands: &["forms"],
        },
        "apify" => Port {
            id: "com.tezbar.native.apify",
            commands: &["actors", "runs"],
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
            if self.0 == "teamwork" {
                tray::start::<Timers>(ctx)?;
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "teamwork" => tray::activate::<Timers>(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "teamwork" => tray::event::<Timers>(ctx, params).await,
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
                "bamboohr" => bamboohr::handle(ctx, command, op, payload, state).await,
                "clockodo" => clockodo::handle(ctx, command, op, payload, state).await,
                "timely" => timely::handle(ctx, command, op, payload, state).await,
                "teamwork" => teamwork::handle(ctx, command, op, payload, state).await,
                "twenty" => twenty::handle(ctx, command, op, payload, state).await,
                "featurebase" => featurebase::handle(ctx, command, op, payload, state).await,
                "tally" => tally::handle(ctx, command, op, payload, state).await,
                "formizee" => formizee::handle(ctx, command, op, payload, state).await,
                "youform" => youform::handle(ctx, command, op, payload, state).await,
                "apify" => apify::handle(ctx, command, op, payload, state).await,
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
