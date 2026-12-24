mod youtube;
mod twitch;
mod metube;
mod lastfm;
mod soundboard;
mod shared;
mod vault;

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
        "youtube" => Port {
            id: "com.tezbar.native.youtube",
            commands: &["search-videos", "search-channel", "popular-videos", "search-live", "quick-search", "search-selected-text"],
        },
        "twitch" => Port {
            id: "com.tezbar.native.twitch",
            commands: &["index", "game", "following", "live"],
        },
        "metube" => Port {
            id: "com.tezbar.native.metube",
            commands: &["clipboard-to-metube", "add-to-metube"],
        },
        "lastfm" => Port {
            id: "com.tezbar.native.lastfm",
            commands: &["menubar", "now-playing", "combined", "songs", "recent", "artists", "albums"],
        },
        "soundboard" => Port {
            id: "com.tezbar.native.soundboard",
            commands: &["index", "favorite1", "favorite2", "favorite3", "favorite4", "favorite5", "favorite6", "favorite7", "favorite8", "favorite9", "favorite10"],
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
                "twitch" => twitch::start(ctx)?,
                "lastfm" => lastfm::start(ctx)?,
                _ => {}
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "twitch" => twitch::background_activate(ctx, params).await,
                "lastfm" => lastfm::background_activate(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "twitch" => twitch::background_event(ctx, params).await,
                "lastfm" => lastfm::background_event(ctx, params).await,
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
                "youtube" => youtube::handle(ctx, command, op, payload, state).await,
                "twitch" => twitch::handle(ctx, command, op, payload, state).await,
                "metube" => metube::handle(ctx, command, op, payload, state).await,
                "lastfm" => lastfm::handle(ctx, command, op, payload, state).await,
                "soundboard" => soundboard::handle(ctx, command, op, payload, state).await,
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
