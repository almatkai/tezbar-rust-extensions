mod premier_league;
mod fotmob;
mod world_cup;
mod chess_com;
mod github_status;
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
        "premier-league" => Port {
            id: "com.tezbar.native.premier-league",
            commands: &["table", "match", "fixture", "club", "player", "award"],
        },
        "fotmob" => Port {
            id: "com.tezbar.native.fotmob",
            commands: &["matchday", "favorite", "team", "player", "league-table", "match-detail", "search-players", "search-teams", "favorite-league-tables", "favorite-upcoming-matches"],
        },
        "world-cup" => Port {
            id: "com.tezbar.native.world-cup",
            commands: &["index", "menubar", "score-subtitle"],
        },
        "chess-com" => Port {
            id: "com.tezbar.native.chess-com",
            commands: &["play-1-min", "play-1-1", "play-2-1", "play-3-min", "play-3-2", "play-5-min", "play-10-min", "play-10-5", "play-15-10", "play-20-min", "play-30-min", "play-60-min"],
        },
        "github-status" => Port {
            id: "com.tezbar.native.github-status",
            commands: &["index"],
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
            if self.0 == "world-cup" {
                world_cup::start(ctx)?;
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "world-cup" => world_cup::background_activate(ctx, params).await,
                _ => Err("This extension does not run in the background".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "world-cup" => world_cup::background_event(ctx, params).await,
                _ => Err("This extension does not run in the background".into()),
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
                "premier-league" => premier_league::handle(ctx, command, op, payload, state).await,
                "fotmob" => fotmob::handle(ctx, command, op, payload, state).await,
                "world-cup" => world_cup::handle(ctx, command, op, payload, state).await,
                "chess-com" => chess_com::handle(ctx, command, op, payload, state).await,
                "github-status" => github_status::handle(ctx, command, op, payload, state).await,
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
