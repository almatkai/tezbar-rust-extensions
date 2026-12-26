mod elixir;
mod forgejo;
mod hardcover;
mod html;
mod kit;
mod miniflux;
mod multi_force;
mod net;
mod pitchfork;
mod places;
mod process;
mod send_to_e_reader;
mod webkit_developer_docs;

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
        "miniflux" => Port {
            id: "com.tezbar.native.miniflux",
            commands: &["add-subscription", "search", "read-recent-entries", "open-miniflux", "refresh-all-feeds"],
        },
        "pitchfork" => Port {
            id: "com.tezbar.native.pitchfork",
            commands: &["reviews"],
        },
        "multi-force" => Port {
            id: "com.tezbar.native.multi-force",
            commands: &["index"],
        },
        "elixir" => Port {
            id: "com.tezbar.native.elixir",
            commands: &["search-modules", "search-functions"],
        },
        "hardcover" => Port {
            id: "com.tezbar.native.hardcover",
            commands: &["search-books", "want-to-read-books", "currently-reading-books", "read-books", "did-not-finish-books", "manage-lists", "create-list"],
        },
        "send-to-e-reader" => Port {
            id: "com.tezbar.native.send-to-e-reader",
            commands: &["send-book"],
        },
        "webkit-developer-docs" => Port {
            id: "com.tezbar.native.webkit-developer-docs",
            commands: &["index"],
        },
        "forgejo" => Port {
            id: "com.tezbar.native.forgejo",
            commands: &["repo-search", "notifications", "user-repo-search"],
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
                "miniflux" => miniflux::handle(ctx, command, op, payload, state).await,
                "pitchfork" => pitchfork::handle(ctx, command, op, payload, state).await,
                "multi-force" => multi_force::handle(ctx, command, op, payload, state).await,
                "elixir" => elixir::handle(ctx, command, op, payload, state).await,
                "hardcover" => hardcover::handle(ctx, command, op, payload, state).await,
                "send-to-e-reader" => send_to_e_reader::handle(ctx, command, op, payload, state).await,
                "webkit-developer-docs" => webkit_developer_docs::handle(ctx, command, op, payload, state).await,
                "forgejo" => forgejo::handle(ctx, command, op, payload, state).await,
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
