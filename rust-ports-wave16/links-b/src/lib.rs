mod kit;
mod dub;
mod gistly;
mod doppler_share_secrets;
mod pinboard;
mod coda_bookmarks_search;
mod share_my_code;
mod open_in_json_hero;
mod tldraw;
mod whimsical;
mod excalidraw;
mod save_to_cubox;
mod send_to_flomo;
mod matter;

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
        "dub" => Port {
            id: "com.tezbar.native.dub",
            commands: &["shorten-link", "search-links"],
        },
        "gistly" => Port {
            id: "com.tezbar.native.gistly",
            commands: &["get-insights", "get-transcript", "get-summary"],
        },
        "doppler-share-secrets" => Port {
            id: "com.tezbar.native.doppler-share-secrets",
            commands: &["index", "clipboardSecret", "search-projects"],
        },
        "pinboard" => Port {
            id: "com.tezbar.native.pinboard",
            commands: &["addBookmark", "searchBookmarks", "searchBookmarksWithConstantTags"],
        },
        "coda-bookmarks-search" => Port {
            id: "com.tezbar.native.coda-bookmarks-search",
            commands: &["index"],
        },
        "share-my-code" => Port {
            id: "com.tezbar.native.share-my-code",
            commands: &["create", "get", "recent"],
        },
        "open-in-json-hero" => Port {
            id: "com.tezbar.native.open-in-json-hero",
            commands: &["index"],
        },
        "tldraw" => Port {
            id: "com.tezbar.native.tldraw",
            commands: &["create-project", "add-existing-project", "list-projects"],
        },
        "whimsical" => Port {
            id: "com.tezbar.native.whimsical",
            commands: &["info"],
        },
        "excalidraw" => Port {
            id: "com.tezbar.native.excalidraw",
            commands: &["import-new", "open-saved", "remove-saved", "open"],
        },
        "save-to-cubox" => Port {
            id: "com.tezbar.native.save-to-cubox",
            commands: &["save-to-cubox"],
        },
        "send-to-flomo" => Port {
            id: "com.tezbar.native.send-to-flomo",
            commands: &["send-to-flomo"],
        },
        "matter" => Port {
            id: "com.tezbar.native.matter",
            commands: &["index", "bookmark-url"],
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
                "dub" => dub::handle(ctx, command, op, payload, state).await,
                "gistly" => gistly::handle(ctx, command, op, payload, state).await,
                "doppler-share-secrets" => doppler_share_secrets::handle(ctx, command, op, payload, state).await,
                "pinboard" => pinboard::handle(ctx, command, op, payload, state).await,
                "coda-bookmarks-search" => coda_bookmarks_search::handle(ctx, command, op, payload, state).await,
                "share-my-code" => share_my_code::handle(ctx, command, op, payload, state).await,
                "open-in-json-hero" => open_in_json_hero::handle(ctx, command, op, payload, state).await,
                "tldraw" => tldraw::handle(ctx, command, op, payload, state).await,
                "whimsical" => whimsical::handle(ctx, command, op, payload, state).await,
                "excalidraw" => excalidraw::handle(ctx, command, op, payload, state).await,
                "save-to-cubox" => save_to_cubox::handle(ctx, command, op, payload, state).await,
                "send-to-flomo" => send_to_flomo::handle(ctx, command, op, payload, state).await,
                "matter" => matter::handle(ctx, command, op, payload, state).await,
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
