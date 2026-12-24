mod capacities;
mod supernotes;
mod memos;
mod karakeep;
mod fabric;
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
        "capacities" => Port {
            id: "com.tezbar.native.capacities",
            commands: &["open-spaces", "search-content", "create-weblink", "create-task", "save-to-daily-note"],
        },
        "supernotes" => Port {
            id: "com.tezbar.native.supernotes",
            commands: &["send", "daily", "create", "search"],
        },
        "memos" => Port {
            id: "com.tezbar.native.memos",
            commands: &["sendMemo", "sendMemoForm", "openMemoWebsite", "memosList"],
        },
        "karakeep" => Port {
            id: "com.tezbar.native.karakeep",
            commands: &["bookmarks", "lists", "tags", "createBookmark", "createNote", "createList", "notes", "highlights", "stats", "backups", "quickBookmark", "updateKarakeep"],
        },
        "fabric" => Port {
            id: "com.tezbar.native.fabric",
            commands: &["search-fabric", "create-notepad", "create-bookmark"],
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
                "capacities" => capacities::handle(ctx, command, op, payload, state).await,
                "supernotes" => supernotes::handle(ctx, command, op, payload, state).await,
                "memos" => memos::handle(ctx, command, op, payload, state).await,
                "karakeep" => karakeep::handle(ctx, command, op, payload, state).await,
                "fabric" => fabric::handle(ctx, command, op, payload, state).await,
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
