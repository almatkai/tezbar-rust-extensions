mod genius_lyrics;
mod odesli;
mod setlist_fm;
mod letterboxd;
mod series_rating_graphs;
mod binge_clock;
mod discogs;
mod spanish_tv_guide;
mod metacritic;
mod neodb;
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
        "genius-lyrics" => Port {
            id: "com.tezbar.native.genius-lyrics",
            commands: &["index", "lyric-search"],
        },
        "odesli" => Port {
            id: "com.tezbar.native.odesli",
            commands: &["index", "history"],
        },
        "setlist-fm" => Port {
            id: "com.tezbar.native.setlist-fm",
            commands: &["search-by-artist"],
        },
        "letterboxd" => Port {
            id: "com.tezbar.native.letterboxd",
            commands: &["search-movies-page"],
        },
        "series-rating-graphs" => Port {
            id: "com.tezbar.native.series-rating-graphs",
            commands: &["search-shows"],
        },
        "binge-clock" => Port {
            id: "com.tezbar.native.binge-clock",
            commands: &["calculate-time"],
        },
        "discogs" => Port {
            id: "com.tezbar.native.discogs",
            commands: &["index", "search-text", "search-catno", "search-barcode", "search-current-track"],
        },
        "spanish-tv-guide" => Port {
            id: "com.tezbar.native.spanish-tv-guide",
            commands: &["index"],
        },
        "metacritic" => Port {
            id: "com.tezbar.native.metacritic",
            commands: &["search-metacritic"],
        },
        "neodb" => Port {
            id: "com.tezbar.native.neodb",
            commands: &["search", "account"],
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
                "genius-lyrics" => genius_lyrics::handle(ctx, command, op, payload, state).await,
                "odesli" => odesli::handle(ctx, command, op, payload, state).await,
                "setlist-fm" => setlist_fm::handle(ctx, command, op, payload, state).await,
                "letterboxd" => letterboxd::handle(ctx, command, op, payload, state).await,
                "series-rating-graphs" => series_rating_graphs::handle(ctx, command, op, payload, state).await,
                "binge-clock" => binge_clock::handle(ctx, command, op, payload, state).await,
                "discogs" => discogs::handle(ctx, command, op, payload, state).await,
                "spanish-tv-guide" => spanish_tv_guide::handle(ctx, command, op, payload, state).await,
                "metacritic" => metacritic::handle(ctx, command, op, payload, state).await,
                "neodb" => neodb::handle(ctx, command, op, payload, state).await,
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
