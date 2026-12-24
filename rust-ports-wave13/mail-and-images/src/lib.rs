mod files;
mod html_text;
mod mail_tm;
mod mailsy;
mod tempmail;
mod google_lens;
mod youtube_companion;
mod imgur;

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
        "mailsy" => Port {
            id: "com.tezbar.native.mailsy",
            commands: &["mailsy"],
        },
        "tempmail" => Port {
            id: "com.tezbar.native.tempmail",
            commands: &["tempmail", "reset"],
        },
        "google-lens" => Port {
            id: "com.tezbar.native.google-lens",
            commands: &["search-image-with-google-lens"],
        },
        "youtube-companion" => Port {
            id: "com.tezbar.native.youtube-companion",
            commands: &["play-without-playlist", "search-with-youtube", "open-subscriptions"],
        },
        "imgur" => Port {
            id: "com.tezbar.native.imgur",
            commands: &["index", "view-images"],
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
                "mailsy" => mailsy::handle(ctx, command, op, payload, state).await,
                "tempmail" => tempmail::handle(ctx, command, op, payload, state).await,
                "google-lens" => google_lens::handle(ctx, command, op, payload, state).await,
                "youtube-companion" => youtube_companion::handle(ctx, command, op, payload, state).await,
                "imgur" => imgur::handle(ctx, command, op, payload, state).await,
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
