mod steamgriddb;
mod protondb;
mod board_game_geek;
mod yu_gi_oh_card_lookup;
mod modrinth;
mod lol_esports;
mod esports_pass;
mod ligue_1;
mod anilist_airing_schedule;
mod laby_net;
mod shared;

use serde_json::Value;
use tezbar_port_kit::reply;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "steamgriddb" => Port {
            id: "com.tezbar.native.steamgriddb",
            commands: &["browse"],
        },
        "protondb" => Port {
            id: "com.tezbar.native.protondb",
            commands: &["browse"],
        },
        "board-game-geek" => Port {
            id: "com.tezbar.native.board-game-geek",
            commands: &["index"],
        },
        "yu-gi-oh-card-lookup" => Port {
            id: "com.tezbar.native.yu-gi-oh-card-lookup",
            commands: &["search-card"],
        },
        "modrinth" => Port {
            id: "com.tezbar.native.modrinth",
            commands: &["search"],
        },
        "lol-esports" => Port {
            id: "com.tezbar.native.lol-esports",
            commands: &["show-schedule", "show-standings"],
        },
        "esports-pass" => Port {
            id: "com.tezbar.native.esports-pass",
            commands: &["matches", "results", "tournaments"],
        },
        "ligue-1" => Port {
            id: "com.tezbar.native.ligue-1",
            commands: &["table", "result", "club"],
        },
        "anilist-airing-schedule" => Port {
            id: "com.tezbar.native.anilist-airing-schedule",
            commands: &["index"],
        },
        "laby-net" => Port {
            id: "com.tezbar.native.laby-net",
            commands: &["profile-search", "skin-search", "cape-search"],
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
                "steamgriddb" => steamgriddb::handle(ctx, command, op, payload, state).await,
                "protondb" => protondb::handle(ctx, command, op, payload, state).await,
                "board-game-geek" => board_game_geek::handle(ctx, command, op, payload, state).await,
                "yu-gi-oh-card-lookup" => yu_gi_oh_card_lookup::handle(ctx, command, op, payload, state).await,
                "modrinth" => modrinth::handle(ctx, command, op, payload, state).await,
                "lol-esports" => lol_esports::handle(ctx, command, op, payload, state).await,
                "esports-pass" => esports_pass::handle(ctx, command, op, payload, state).await,
                "ligue-1" => ligue_1::handle(ctx, command, op, payload, state).await,
                "anilist-airing-schedule" => anilist_airing_schedule::handle(ctx, command, op, payload, state).await,
                "laby-net" => laby_net::handle(ctx, command, op, payload, state).await,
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
