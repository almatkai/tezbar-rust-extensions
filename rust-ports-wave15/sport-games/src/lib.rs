mod fotcast;
mod laliga;
mod bundesliga;
mod hevy;
mod fitdesk;
mod yazio_tracker;
mod eurovision_song_contest;
mod freetogame;
mod geforce_now;
mod playnite_launcher;
mod shared;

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
        "fotcast" => Port {
            id: "com.tezbar.native.fotcast",
            commands: &["matches", "favorites"],
        },
        "laliga" => Port {
            id: "com.tezbar.native.laliga",
            commands: &["standing", "result", "other", "club"],
        },
        "bundesliga" => Port {
            id: "com.tezbar.native.bundesliga",
            commands: &["table", "result", "club"],
        },
        "hevy" => Port {
            id: "com.tezbar.native.hevy",
            commands: &["search-workouts", "search-routines"],
        },
        "fitdesk" => Port {
            id: "com.tezbar.native.fitdesk",
            commands: &["start-workout", "browse-exercises", "view-statistics", "exercise-reminder"],
        },
        "yazio-tracker" => Port {
            id: "com.tezbar.native.yazio-tracker",
            commands: &["view-daily-goals", "view-daily-foods", "log-food"],
        },
        "eurovision-song-contest" => Port {
            id: "com.tezbar.native.eurovision-song-contest",
            commands: &["explore-contests", "explore-entries", "wins-leaderboard", "explore-countries"],
        },
        "freetogame" => Port {
            id: "com.tezbar.native.freetogame",
            commands: &["search-games"],
        },
        "geforce-now" => Port {
            id: "com.tezbar.native.geforce-now",
            commands: if cfg!(windows) { &["launch-game"] } else { &[] },
        },
        "playnite-launcher" => Port {
            id: "com.tezbar.native.playnite-launcher",
            commands: if cfg!(windows) { &["play-game"] } else { &[] },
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
            if self.0 == "fitdesk" {
                fitdesk::start(ctx)?;
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "fitdesk" => fitdesk::background_activate(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "fitdesk" => fitdesk::background_event(ctx, params).await,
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
                "fotcast" => fotcast::handle(ctx, command, op, payload, state).await,
                "laliga" => laliga::handle(ctx, command, op, payload, state).await,
                "bundesliga" => bundesliga::handle(ctx, command, op, payload, state).await,
                "hevy" => hevy::handle(ctx, command, op, payload, state).await,
                "fitdesk" => fitdesk::handle(ctx, command, op, payload, state).await,
                "yazio-tracker" => yazio_tracker::handle(ctx, command, op, payload, state).await,
                "eurovision-song-contest" => eurovision_song_contest::handle(ctx, command, op, payload, state).await,
                "freetogame" => freetogame::handle(ctx, command, op, payload, state).await,
                "geforce-now" => geforce_now::handle(ctx, command, op, payload, state).await,
                "playnite-launcher" => playnite_launcher::handle(ctx, command, op, payload, state).await,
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
