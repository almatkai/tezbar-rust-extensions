mod balatro_compendium;
mod caschys_blog;
mod ccfddl;
mod html;
mod kit;
mod literal;
mod namuwiki;
mod net;
mod personio;
mod pinned;
mod pritunl;
mod secrets;
mod solidtime;
mod steam_player_counts;
mod surfs_up;
mod tennis_standings;
mod yaml;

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
        "caschys-blog" => Port {
            id: "com.tezbar.native.caschys-blog",
            commands: &["latest-articles", "submit-tip", "search-blog", "open-website"],
        },
        "ccfddl" => Port {
            id: "com.tezbar.native.ccfddl",
            commands: &["search"],
        },
        "literal" => Port {
            id: "com.tezbar.native.literal",
            commands: &["literal"],
        },
        "namuwiki" => Port {
            id: "com.tezbar.native.namuwiki",
            commands: &["search-documents", "recently-changed-documents", "trending-searches"],
        },
        "personio" => Port {
            id: "com.tezbar.native.personio",
            commands: &["trackTimeCommand", "addPastTimesCommand", "findEmployeeNumberCommand", "attendancesCommand"],
        },
        "solidtime" => Port {
            id: "com.tezbar.native.solidtime",
            commands: &["manage-time", "manage-clients", "manage-projects"],
        },
        "balatro-compendium" => Port {
            id: "com.tezbar.native.balatro-compendium",
            commands: &["jokers", "tarot", "decks", "planets", "spectral", "voucher", "vouchersplus", "enhancements", "seals", "tags", "blinds", "boosters"],
        },
        "tennis-standings" => Port {
            id: "com.tezbar.native.tennis-standings",
            commands: &["atp-live-rankings", "wta-live-rankings", "atp-race", "wta-race"],
        },
        "surfs-up" => Port {
            id: "com.tezbar.native.surfs-up",
            commands: &["index"],
        },
        "pritunl" => Port {
            id: "com.tezbar.native.pritunl",
            commands: &["index"],
        },
        "steam-player-counts" => Port {
            id: "com.tezbar.native.steam-player-counts",
            commands: &["steamPlayerCounts"],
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
                "caschys-blog" => caschys_blog::handle(ctx, command, op, payload, state).await,
                "ccfddl" => ccfddl::handle(ctx, command, op, payload, state).await,
                "literal" => literal::handle(ctx, command, op, payload, state).await,
                "namuwiki" => namuwiki::handle(ctx, command, op, payload, state).await,
                "personio" => personio::handle(ctx, command, op, payload, state).await,
                "solidtime" => solidtime::handle(ctx, command, op, payload, state).await,
                "balatro-compendium" => balatro_compendium::handle(ctx, command, op, payload, state).await,
                "tennis-standings" => tennis_standings::handle(ctx, command, op, payload, state).await,
                "surfs-up" => surfs_up::handle(ctx, command, op, payload, state).await,
                "pritunl" => pritunl::handle(ctx, command, op, payload, state).await,
                "steam-player-counts" => steam_player_counts::handle(ctx, command, op, payload, state).await,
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
