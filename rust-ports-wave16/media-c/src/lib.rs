mod shared;

mod tmdb;
mod music_link_converter;
mod plex;
mod navidrome;
mod kinopoisk;
mod itch_io;
mod guitar_chords;
mod chords_and_tabs;
mod ratingsdb;
mod douban;
mod apple_books;
mod sonos;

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
        "tmdb" => Port {
            id: "com.tezbar.native.tmdb",
            commands: &["search", "now-playing", "top-rated", "upcoming-movies", "get-episode-info"],
        },
        "music-link-converter" => Port {
            id: "com.tezbar.native.music-link-converter",
            commands: &["index", "manage-providers"],
        },
        "plex" => Port {
            id: "com.tezbar.native.plex",
            commands: &["index", "sessions"],
        },
        "navidrome" => Port {
            id: "com.tezbar.native.navidrome",
            commands: &["search", "recently-added", "most-played", "playlists"],
        },
        "kinopoisk" => Port {
            id: "com.tezbar.native.kinopoisk",
            commands: &["searchMovie"],
        },
        "itch-io" => Port {
            id: "com.tezbar.native.itch-io",
            commands: &["index", "my_games"],
        },
        "guitar-chords" => Port {
            id: "com.tezbar.native.guitar-chords",
            commands: &["chords-quickfind", "chords-search"],
        },
        "chords-and-tabs" => Port {
            id: "com.tezbar.native.chords-and-tabs",
            commands: &["guitaretab", "songsterr"],
        },
        "ratingsdb" => Port {
            id: "com.tezbar.native.ratingsdb",
            commands: &["search-ratings", "view-watchlist"],
        },
        "douban" => Port {
            id: "com.tezbar.native.douban",
            commands: &["search-movies", "search-books", "search-music", "search-groups", "search-users", "search-sites", "search-games"],
        },
        "apple-books" => Port {
            id: "com.tezbar.native.apple-books",
            commands: &["index"],
        },
        "sonos" => Port {
            id: "com.tezbar.native.sonos",
            commands: &["play-pause", "set-group", "now-playing", "increase-volume", "decrease-volume", "next-track", "previous-track"],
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
            if self.0 == "sonos" {
                sonos::start(ctx)?;
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "sonos" => sonos::background_activate(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "sonos" => sonos::background_event(ctx, params).await,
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
                "tmdb" => tmdb::handle(ctx, command, op, payload, state).await,
                "music-link-converter" => music_link_converter::handle(ctx, command, op, payload, state).await,
                "plex" => plex::handle(ctx, command, op, payload, state).await,
                "navidrome" => navidrome::handle(ctx, command, op, payload, state).await,
                "kinopoisk" => kinopoisk::handle(ctx, command, op, payload, state).await,
                "itch-io" => itch_io::handle(ctx, command, op, payload, state).await,
                "guitar-chords" => guitar_chords::handle(ctx, command, op, payload, state).await,
                "chords-and-tabs" => chords_and_tabs::handle(ctx, command, op, payload, state).await,
                "ratingsdb" => ratingsdb::handle(ctx, command, op, payload, state).await,
                "douban" => douban::handle(ctx, command, op, payload, state).await,
                "apple-books" => apple_books::handle(ctx, command, op, payload, state).await,
                "sonos" => sonos::handle(ctx, command, op, payload, state).await,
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
