mod feed;
mod kit;
mod markup;

mod mlb_scores;
mod mood;
mod homepage;
mod drug_search;
mod smartthings_connector;
mod rescuetime_focus_session_trigger;
mod lego_bricks;
mod espn;
mod macstories;
mod ars_technica;
mod thesvg;
mod react_devtools;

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
        "mlb-scores" => Port {
            id: "com.tezbar.native.mlb-scores",
            commands: &["index", "searchPlayers", "standings"],
        },
        "mood" => Port {
            id: "com.tezbar.native.mood",
            commands: &["record-mood", "search-moods", "view-charts"],
        },
        "homepage" => Port {
            id: "com.tezbar.native.homepage",
            commands: &["services", "bookmarks"],
        },
        "drug-search" => Port {
            id: "com.tezbar.native.drug-search",
            commands: &["search-drugs"],
        },
        "smartthings-connector" => Port {
            id: "com.tezbar.native.smartthings-connector",
            commands: &["show-lights", "show-location-mode", "show-rooms", "show-scenes", "show-all-devices"],
        },
        "rescuetime-focus-session-trigger" => Port {
            id: "com.tezbar.native.rescuetime-focus-session-trigger",
            commands: &["rescueTimeToday", "startFocusTime", "endFocusTime", "focusTimeFeed", "alertsFeed", "dailyHighlights", "logDailyHighlight", "logOfflineTime"],
        },
        "lego-bricks" => Port {
            id: "com.tezbar.native.lego-bricks",
            commands: &["colors", "minifigs", "sets", "parts", "latest-sets"],
        },
        "espn" => Port {
            id: "com.tezbar.native.espn",
            commands: &["index"],
        },
        "macstories" => Port {
            id: "com.tezbar.native.macstories",
            commands: &["browse-articles"],
        },
        "ars-technica" => Port {
            id: "com.tezbar.native.ars-technica",
            commands: &["index"],
        },
        "thesvg" => Port {
            id: "com.tezbar.native.thesvg",
            commands: &["search-icons", "search-flags", "search-ui-icons", "copy-icon"],
        },
        "react-devtools" => Port {
            id: "com.tezbar.native.react-devtools",
            commands: &["react-devtools"],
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
                "mlb-scores" => mlb_scores::handle(ctx, command, op, payload, state).await,
                "mood" => mood::handle(ctx, command, op, payload, state).await,
                "homepage" => homepage::handle(ctx, command, op, payload, state).await,
                "drug-search" => drug_search::handle(ctx, command, op, payload, state).await,
                "smartthings-connector" => smartthings_connector::handle(ctx, command, op, payload, state).await,
                "rescuetime-focus-session-trigger" => rescuetime_focus_session_trigger::handle(ctx, command, op, payload, state).await,
                "lego-bricks" => lego_bricks::handle(ctx, command, op, payload, state).await,
                "espn" => espn::handle(ctx, command, op, payload, state).await,
                "macstories" => macstories::handle(ctx, command, op, payload, state).await,
                "ars-technica" => ars_technica::handle(ctx, command, op, payload, state).await,
                "thesvg" => thesvg::handle(ctx, command, op, payload, state).await,
                "react-devtools" => react_devtools::handle(ctx, command, op, payload, state).await,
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
