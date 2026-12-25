mod raycast_arcade;
mod nba_game_viewer;
mod snake;
mod browsers_profiles;
mod chatgpt3_prompt;
mod polished;
mod the_blue_cloud;
mod rss_reader;
mod raytyping;
mod capture_fullpage_of_website;

mod browsers;
#[cfg(all(windows, not(feature = "fixture-network")))]
mod detached;
mod markup;
mod play;
mod random;
mod secrets;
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
        "raycast-arcade" => Port {
            id: "com.tezbar.native.raycast-arcade",
            commands: &["tetris", "dino", "wordle", "snake", "game2048", "search"],
        },
        "nba-game-viewer" => Port {
            id: "com.tezbar.native.nba-game-viewer",
            commands: &["upcoming-games", "standings", "headlines", "scores"],
        },
        "snake" => Port {
            id: "com.tezbar.native.snake",
            commands: &["snake"],
        },
        "browsers-profiles" => Port {
            id: "com.tezbar.native.browsers-profiles",
            commands: &["index"],
        },
        "chatgpt3-prompt" => Port {
            id: "com.tezbar.native.chatgpt3-prompt",
            commands: &["index"],
        },
        "polished" => Port {
            id: "com.tezbar.native.polished",
            commands: &["convert-hex", "convert-rgb", "contrast-ratio", "color-utilities"],
        },
        "the-blue-cloud" => Port {
            id: "com.tezbar.native.the-blue-cloud",
            commands: &["search-dropbox-files"],
        },
        "rss-reader" => Port {
            id: "com.tezbar.native.rss-reader",
            commands: &["feeds", "subscription-form", "stories"],
        },
        "raytyping" => Port {
            id: "com.tezbar.native.raytyping",
            commands: &["raytype"],
        },
        "capture-fullpage-of-website" => Port {
            id: "com.tezbar.native.capture-fullpage-of-website",
            commands: &["screenshot-full-page"],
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
                "raycast-arcade" => raycast_arcade::handle(ctx, command, op, payload, state).await,
                "nba-game-viewer" => nba_game_viewer::handle(ctx, command, op, payload, state).await,
                "snake" => snake::handle(ctx, command, op, payload, state).await,
                "browsers-profiles" => browsers_profiles::handle(ctx, command, op, payload, state).await,
                "chatgpt3-prompt" => chatgpt3_prompt::handle(ctx, command, op, payload, state).await,
                "polished" => polished::handle(ctx, command, op, payload, state).await,
                "the-blue-cloud" => the_blue_cloud::handle(ctx, command, op, payload, state).await,
                "rss-reader" => rss_reader::handle(ctx, command, op, payload, state).await,
                "raytyping" => raytyping::handle(ctx, command, op, payload, state).await,
                "capture-fullpage-of-website" => capture_fullpage_of_website::handle(ctx, command, op, payload, state).await,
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
