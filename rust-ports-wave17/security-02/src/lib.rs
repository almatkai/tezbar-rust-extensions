mod aegis;
mod braid;
mod cache_control_builder;
mod cryptgeon;
mod fathom;
mod glossary;
mod kit;
mod lichess_org;
mod musicbrainz;
mod share;
mod yasb;
mod yopass;

use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tezbar_port_kit::reply;

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "aegis" => Port {
            id: "com.tezbar.native.aegis",
            commands: &["search-aegis-otp"],
        },
        "cryptgeon" => Port {
            id: "com.tezbar.native.cryptgeon",
            commands: &["create-note", "send-encrypted-text"],
        },
        "yopass" => Port {
            id: "com.tezbar.native.yopass",
            commands: &["encryptmessage"],
        },
        "fathom" => Port {
            id: "com.tezbar.native.fathom",
            commands: &["search-meetings", "search-team-members"],
        },
        "glossary" => Port {
            id: "com.tezbar.native.glossary",
            commands: &["search-in-the-glossary", "insert-term", "import-terms", "export-terms"],
        },
        "musicbrainz" => Port {
            id: "com.tezbar.native.musicbrainz",
            commands: &["search"],
        },
        "yasb" => Port {
            id: "com.tezbar.native.yasb",
            // YASB exists only for Windows.
            commands: if cfg!(windows) {
                &["start", "stop", "reload", "update", "version", "enable-autostart", "disable-autostart", "show-bar", "hide-bar", "toggle-bar", "toggle-widget", "monitor-information"]
            } else {
                &[]
            },
        },
        "cache-control-builder" => Port {
            id: "com.tezbar.native.cache-control-builder",
            commands: &["index"],
        },
        "braid" => Port {
            id: "com.tezbar.native.braid",
            commands: &["search-docs", "search-iconography"],
        },
        "lichess-org" => Port {
            id: "com.tezbar.native.lichess-org",
            commands: &["index"],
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
                "aegis" => aegis::handle(ctx, command, op, payload, state).await,
                "cryptgeon" => cryptgeon::handle(ctx, command, op, payload, state).await,
                "yopass" => yopass::handle(ctx, command, op, payload, state).await,
                "fathom" => fathom::handle(ctx, command, op, payload, state).await,
                "glossary" => glossary::handle(ctx, command, op, payload, state).await,
                "musicbrainz" => musicbrainz::handle(ctx, command, op, payload, state).await,
                "yasb" => yasb::handle(ctx, command, op, payload, state).await,
                "cache-control-builder" => cache_control_builder::handle(ctx, command, op, payload, state).await,
                "braid" => braid::handle(ctx, command, op, payload, state).await,
                "lichess-org" => lichess_org::handle(ctx, command, op, payload, state).await,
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
