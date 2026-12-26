mod fantasy_premier_league_rankings;
mod focus_flow;
mod fathom_analytics_stats;
mod arc_helper;
mod disney;
mod donut;
mod nano_games;
mod cocktail_db;
mod public_bug_bounty_and_vulnerability_disclosure_programs;
mod clock;
mod countries;
mod kit;
mod random;
mod secrets;
mod tray;

use fantasy_premier_league_rankings::Points;
use fathom_analytics_stats::Live;
use focus_flow::Clock;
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
        "fantasy-premier-league-rankings" => Port {
            id: "com.tezbar.native.fantasy-premier-league-rankings",
            commands: &["my-team", "price-changes", "players", "fixtures", "history", "rankings", "menu-bar", "open-team"],
        },
        "focus-flow" => Port {
            id: "com.tezbar.native.focus-flow",
            commands: &["create-team", "menu-bar", "join-team", "team-settings", "start-session", "stop-session", "leaderboard", "modify-session", "my-stats"],
        },
        "fathom-analytics-stats" => Port {
            id: "com.tezbar.native.fathom-analytics-stats",
            commands: &["browse-pageviews", "browse-referrers", "browse-devices", "browse-browsers", "browse-countries", "current-visitors-menu-bar", "current-visitors", "open-dashboard", "open-site-settings"],
        },
        "arc-helper" => Port {
            id: "com.tezbar.native.arc-helper",
            commands: &["search-items", "search-arcs", "search-quests", "event-timers", "traders", "open-map", "blueprints"],
        },
        "disney" => Port {
            id: "com.tezbar.native.disney",
            commands: &["index"],
        },
        "donut" => Port {
            id: "com.tezbar.native.donut",
            commands: &["show-donut"],
        },
        "nano-games" => Port {
            id: "com.tezbar.native.nano-games",
            commands: &["play-nano-snake"],
        },
        "cocktail-db" => Port {
            id: "com.tezbar.native.cocktail-db",
            commands: &["search-cocktail-by-name", "search-cocktail-by-ingredient"],
        },
        "public-bug-bounty-and-vulnerability-disclosure-programs" => Port {
            id: "com.tezbar.native.public-bug-bounty-and-vulnerability-disclosure-programs",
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
            match self.0 {
                "fantasy-premier-league-rankings" => tray::start::<Points>(ctx)?,
                "focus-flow" => tray::start::<Clock>(ctx)?,
                "fathom-analytics-stats" => tray::start::<Live>(ctx)?,
                _ => {}
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "fantasy-premier-league-rankings" => tray::activate::<Points>(ctx, params).await,
                "focus-flow" => tray::activate::<Clock>(ctx, params).await,
                "fathom-analytics-stats" => tray::activate::<Live>(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "fantasy-premier-league-rankings" => tray::event::<Points>(ctx, params).await,
                "focus-flow" => tray::event::<Clock>(ctx, params).await,
                "fathom-analytics-stats" => tray::event::<Live>(ctx, params).await,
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
                "fantasy-premier-league-rankings" => fantasy_premier_league_rankings::handle(ctx, command, op, payload, state).await,
                "focus-flow" => focus_flow::handle(ctx, command, op, payload, state).await,
                "fathom-analytics-stats" => fathom_analytics_stats::handle(ctx, command, op, payload, state).await,
                "arc-helper" => arc_helper::handle(ctx, command, op, payload, state).await,
                "disney" => disney::handle(ctx, command, op, payload, state).await,
                "donut" => donut::handle(ctx, command, op, payload, state).await,
                "nano-games" => nano_games::handle(ctx, command, op, payload, state).await,
                "cocktail-db" => cocktail_db::handle(ctx, command, op, payload, state).await,
                "public-bug-bounty-and-vulnerability-disclosure-programs" => public_bug_bounty_and_vulnerability_disclosure_programs::handle(ctx, command, op, payload, state).await,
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
