mod canvascast;
mod checksum;
mod cpf_cnpj_generator;
mod gitlab_docs;
mod html;
mod kaalam;
mod kit;
mod must;
mod openstreetmap_search;
mod readwise_to_tana;
mod sabnzbd;
mod snap_jot;
mod squeeze;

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
        "must" => Port {
            id: "com.tezbar.native.must",
            commands: &["index"],
        },
        "canvascast" => Port {
            id: "com.tezbar.native.canvascast",
            commands: &["index", "feed"],
        },
        "checksum" => Port {
            id: "com.tezbar.native.checksum",
            commands: &["checksum", "hashfile", "hashtext", "menubar"],
        },
        "kaalam" => Port {
            id: "com.tezbar.native.kaalam",
            commands: &["index", "now"],
        },
        "squeeze" => Port {
            id: "com.tezbar.native.squeeze",
            commands: &["advanced-squeeze", "natural-speech", "brute-squeeze", "trim-leading-whitespace", "trim-trailing-whitespace", "trim-both-whitespace", "remove-line-breaks"],
        },
        "gitlab-docs" => Port {
            id: "com.tezbar.native.gitlab-docs",
            commands: &["index", "docs", "pajamas", "svgs"],
        },
        "readwise-to-tana" => Port {
            id: "com.tezbar.native.readwise-to-tana",
            commands: &["index"],
        },
        "cpf-cnpj-generator" => Port {
            id: "com.tezbar.native.cpf-cnpj-generator",
            commands: &["cpf", "cnpj"],
        },
        "sabnzbd" => Port {
            id: "com.tezbar.native.sabnzbd",
            commands: &["show-queue", "pause-queue", "resume-queue", "history", "shutdown", "restart", "change-complete-action", "show-warnings"],
        },
        "snap-jot" => Port {
            id: "com.tezbar.native.snap-jot",
            commands: &["memo", "dailyNote", "listFiles"],
        },
        "openstreetmap-search" => Port {
            id: "com.tezbar.native.openstreetmap-search",
            commands: &["travel-home", "travel-to", "search"],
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
        match self.0 {
            "canvascast" | "must" | "readwise-to-tana" => "0.1.1",
            _ => env!("CARGO_PKG_VERSION"),
        }
    }

    fn commands(&self) -> &'static [&'static str] {
        self.1.commands
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "checksum" => checksum::activate(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "checksum" => checksum::event(ctx, params).await,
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
                "must" => must::handle(ctx, command, op, payload, state).await,
                "canvascast" => canvascast::handle(ctx, command, op, payload, state).await,
                "checksum" => checksum::handle(ctx, command, op, payload, state).await,
                "kaalam" => kaalam::handle(ctx, command, op, payload, state).await,
                "squeeze" => squeeze::handle(ctx, command, op, payload, state).await,
                "gitlab-docs" => gitlab_docs::handle(ctx, command, op, payload, state).await,
                "readwise-to-tana" => readwise_to_tana::handle(ctx, command, op, payload, state).await,
                "cpf-cnpj-generator" => cpf_cnpj_generator::handle(ctx, command, op, payload, state).await,
                "sabnzbd" => sabnzbd::handle(ctx, command, op, payload, state).await,
                "snap-jot" => snap_jot::handle(ctx, command, op, payload, state).await,
                "openstreetmap-search" => openstreetmap_search::handle(ctx, command, op, payload, state).await,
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
