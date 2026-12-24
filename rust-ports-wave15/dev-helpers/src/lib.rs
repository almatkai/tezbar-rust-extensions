mod latex_board;
mod tex2typst;
mod webhook_sender;
mod defuddle;
mod sitemap;
mod json_to_gcf_converter;
mod schemastore;
mod definitelytyped;
mod e18e_module_replacements;
mod manifest_viewer;
mod shared;
mod tab;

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
        "latex-board" => Port {
            id: "com.tezbar.native.latex-board",
            commands: &["search-templates", "organize-equations", "create-equation"],
        },
        "tex2typst" => Port {
            id: "com.tezbar.native.tex2typst",
            commands: &["convert-tex-to-typst", "convert-typst-to-tex"],
        },
        "webhook-sender" => Port {
            id: "com.tezbar.native.webhook-sender",
            commands: &["index"],
        },
        "defuddle" => Port {
            id: "com.tezbar.native.defuddle",
            commands: &["get-markdown", "recent-markdown"],
        },
        "sitemap" => Port {
            id: "com.tezbar.native.sitemap",
            commands: &["search-sitemap"],
        },
        "json-to-gcf-converter" => Port {
            id: "com.tezbar.native.json-to-gcf-converter",
            commands: &["convert-json"],
        },
        "schemastore" => Port {
            id: "com.tezbar.native.schemastore",
            commands: &["search-schema-store"],
        },
        "definitelytyped" => Port {
            id: "com.tezbar.native.definitelytyped",
            commands: &["search-types"],
        },
        "e18e-module-replacements" => Port {
            id: "com.tezbar.native.e18e-module-replacements",
            commands: &["search-module-replacements"],
        },
        "manifest-viewer" => Port {
            id: "com.tezbar.native.manifest-viewer",
            commands: &["view-manifest"],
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
                "latex-board" => latex_board::handle(ctx, command, op, payload, state).await,
                "tex2typst" => tex2typst::handle(ctx, command, op, payload, state).await,
                "webhook-sender" => webhook_sender::handle(ctx, command, op, payload, state).await,
                "defuddle" => defuddle::handle(ctx, command, op, payload, state).await,
                "sitemap" => sitemap::handle(ctx, command, op, payload, state).await,
                "json-to-gcf-converter" => json_to_gcf_converter::handle(ctx, command, op, payload, state).await,
                "schemastore" => schemastore::handle(ctx, command, op, payload, state).await,
                "definitelytyped" => definitelytyped::handle(ctx, command, op, payload, state).await,
                "e18e-module-replacements" => e18e_module_replacements::handle(ctx, command, op, payload, state).await,
                "manifest-viewer" => manifest_viewer::handle(ctx, command, op, payload, state).await,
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
