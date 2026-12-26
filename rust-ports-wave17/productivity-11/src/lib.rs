mod html;
mod kit;
mod net;
mod process;
mod tab;

mod pipedrive;
mod attio;
mod mochi;
mod rebrandly;
mod cloudflare_email_routing;
mod yourls;
mod split_video_scenes;
mod zendesk;
mod translate_send_webpage_to_reader;
mod escape_regexp_characters;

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
        "pipedrive" => Port {
            id: "com.tezbar.native.pipedrive",
            commands: &["index", "add-contact", "add-deal"],
        },
        "attio" => Port {
            id: "com.tezbar.native.attio",
            commands: &["lists", "members-and-teams", "notes", "objects", "people", "companies", "deals", "create-person", "create-company", "create-deal", "tasks", "my-tasks", "webhooks"],
        },
        "mochi" => Port {
            id: "com.tezbar.native.mochi",
            commands: &["createCard"],
        },
        "rebrandly" => Port {
            id: "com.tezbar.native.rebrandly",
            commands: &["rebrandly"],
        },
        "cloudflare-email-routing" => Port {
            id: "com.tezbar.native.cloudflare-email-routing",
            commands: &["list-aliases", "create-alias"],
        },
        "yourls" => Port {
            id: "com.tezbar.native.yourls",
            commands: &["list-links", "shorten-link"],
        },
        "split-video-scenes" => Port {
            id: "com.tezbar.native.split-video-scenes",
            commands: &["index"],
        },
        "zendesk" => Port {
            id: "com.tezbar.native.zendesk",
            commands: &["search-zendesk-support-center"],
        },
        "translate-send-webpage-to-reader" => Port {
            id: "com.tezbar.native.translate-send-webpage-to-reader",
            commands: &["translate-send-webpage-to-Reader"],
        },
        "escape-regexp-characters" => Port {
            id: "com.tezbar.native.escape-regexp-characters",
            commands: &["escape-regexp-characters"],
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
                "pipedrive" => pipedrive::handle(ctx, command, op, payload, state).await,
                "attio" => attio::handle(ctx, command, op, payload, state).await,
                "mochi" => mochi::handle(ctx, command, op, payload, state).await,
                "rebrandly" => rebrandly::handle(ctx, command, op, payload, state).await,
                "cloudflare-email-routing" => cloudflare_email_routing::handle(ctx, command, op, payload, state).await,
                "yourls" => yourls::handle(ctx, command, op, payload, state).await,
                "split-video-scenes" => split_video_scenes::handle(ctx, command, op, payload, state).await,
                "zendesk" => zendesk::handle(ctx, command, op, payload, state).await,
                "translate-send-webpage-to-reader" => translate_send_webpage_to_reader::handle(ctx, command, op, payload, state).await,
                "escape-regexp-characters" => escape_regexp_characters::handle(ctx, command, op, payload, state).await,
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
