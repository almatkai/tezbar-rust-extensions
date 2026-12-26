mod advice_slip;
mod esa_search;
mod html;
mod kimai;
mod kit;
mod mound_for_pile;
mod net;
mod prisma_cli_commands;
mod promptnote;
mod secrets;
mod share_a_quote;
mod tab;
mod tray;
mod voicenotes;

use kimai::Hours;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tezbar_port_kit::reply;

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "prisma-cli-commands" => Port {
            id: "com.tezbar.native.prisma-cli-commands",
            commands: &["index"],
        },
        "kimai" => Port {
            id: "com.tezbar.native.kimai",
            commands: &["log-time", "logged-hours", "stop-timer", "timesheets"],
        },
        "promptnote" => Port {
            id: "com.tezbar.native.promptnote",
            commands: &["search-notes", "create-note", "quick-capture", "browse-tags", "favorites", "archive"],
        },
        "esa-search" => Port {
            id: "com.tezbar.native.esa-search",
            commands: &["searchPost", "createPost"],
        },
        "mound-for-pile" => Port {
            id: "com.tezbar.native.mound-for-pile",
            commands: &["index"],
        },
        "voicenotes" => Port {
            id: "com.tezbar.native.voicenotes",
            commands: &["search-notes"],
        },
        "share-a-quote" => Port {
            id: "com.tezbar.native.share-a-quote",
            commands: &["copy-selected-text-as-quote-with-link"],
        },
        "advice-slip" => Port {
            id: "com.tezbar.native.advice-slip",
            commands: &["get-advice"],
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
            if self.0 == "kimai" {
                tray::start::<Hours>(ctx)?;
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "kimai" => tray::activate::<Hours>(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "kimai" => tray::event::<Hours>(ctx, params).await,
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
                "prisma-cli-commands" => prisma_cli_commands::handle(ctx, command, op, payload, state).await,
                "kimai" => kimai::handle(ctx, command, op, payload, state).await,
                "promptnote" => promptnote::handle(ctx, command, op, payload, state).await,
                "esa-search" => esa_search::handle(ctx, command, op, payload, state).await,
                "mound-for-pile" => mound_for_pile::handle(ctx, command, op, payload, state).await,
                "voicenotes" => voicenotes::handle(ctx, command, op, payload, state).await,
                "share-a-quote" => share_a_quote::handle(ctx, command, op, payload, state).await,
                "advice-slip" => advice_slip::handle(ctx, command, op, payload, state).await,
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
