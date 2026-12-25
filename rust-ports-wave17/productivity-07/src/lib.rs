mod files;
mod html;
mod kit;
mod pictures;
mod secrets;
mod tab;

mod remove_background;
mod qrcp;
mod photoroom_image_editing;
mod send_to_kindle;
mod knowyourmeme;
mod emojis_com;
mod key_value;
mod repo_launcher;
mod jotoba;
mod johnny_decimal;
mod scratchpad;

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
        "remove-background---replicate-api" => Port {
            id: "com.tezbar.native.remove-background---replicate-api",
            commands: &["remove-background"],
        },
        "qrcp" => Port {
            id: "com.tezbar.native.qrcp",
            commands: &["receive", "send"],
        },
        "photoroom-image-editing" => Port {
            id: "com.tezbar.native.photoroom-image-editing",
            commands: &["index"],
        },
        "send-to-kindle" => Port {
            id: "com.tezbar.native.send-to-kindle",
            commands: &["send-to-kindle", "preview-and-send-to-kindle", "add-filter", "my-filters", "history", "set-change-sending-method"],
        },
        "knowyourmeme" => Port {
            id: "com.tezbar.native.knowyourmeme",
            commands: &["search"],
        },
        "emojis-com" => Port {
            id: "com.tezbar.native.emojis-com",
            commands: &["search-emojis"],
        },
        "key-value" => Port {
            id: "com.tezbar.native.key-value",
            commands: &["index", "reload-url-no-view"],
        },
        "repo-launcher" => Port {
            id: "com.tezbar.native.repo-launcher",
            commands: &["index", "settings"],
        },
        "jotoba" => Port {
            id: "com.tezbar.native.jotoba",
            commands: &["index"],
        },
        "johnny-decimal" => Port {
            id: "com.tezbar.native.johnny-decimal",
            commands: &["search-areas", "search-categories", "search-ids", "rebuild-index"],
        },
        "scratchpad" => Port {
            id: "com.tezbar.native.scratchpad",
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
                "remove-background---replicate-api" => remove_background::handle(ctx, command, op, payload, state).await,
                "qrcp" => qrcp::handle(ctx, command, op, payload, state).await,
                "photoroom-image-editing" => photoroom_image_editing::handle(ctx, command, op, payload, state).await,
                "send-to-kindle" => send_to_kindle::handle(ctx, command, op, payload, state).await,
                "knowyourmeme" => knowyourmeme::handle(ctx, command, op, payload, state).await,
                "emojis-com" => emojis_com::handle(ctx, command, op, payload, state).await,
                "key-value" => key_value::handle(ctx, command, op, payload, state).await,
                "repo-launcher" => repo_launcher::handle(ctx, command, op, payload, state).await,
                "jotoba" => jotoba::handle(ctx, command, op, payload, state).await,
                "johnny-decimal" => johnny_decimal::handle(ctx, command, op, payload, state).await,
                "scratchpad" => scratchpad::handle(ctx, command, op, payload, state).await,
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
