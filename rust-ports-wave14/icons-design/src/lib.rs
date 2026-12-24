mod lucide_animated;
mod bootstrap_icons;
mod lobehub_icons;
mod selfh_st_icons;
mod soaring_symbols;
mod fontshare;
mod figma_shortcuts;
mod sanity_icons;
mod noun_project;
mod brand_fetch;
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
        "lucide-animated" => Port {
            id: "com.tezbar.native.lucide-animated",
            commands: &["search-icons"],
        },
        "bootstrap-icons" => Port {
            id: "com.tezbar.native.bootstrap-icons",
            commands: &["search-bootstrap-icons"],
        },
        "lobehub-icons" => Port {
            id: "com.tezbar.native.lobehub-icons",
            commands: &["search-icons"],
        },
        "selfh-st-icons" => Port {
            id: "com.tezbar.native.selfh-st-icons",
            commands: &["icons"],
        },
        "soaring-symbols" => Port {
            id: "com.tezbar.native.soaring-symbols",
            commands: &["browse-airlines", "browse-alliances", "airline-info"],
        },
        "fontshare" => Port {
            id: "com.tezbar.native.fontshare",
            commands: &["search-fonts", "search-pairings", "preview-text"],
        },
        "figma-shortcuts" => Port {
            id: "com.tezbar.native.figma-shortcuts",
            commands: &["search-shortcuts"],
        },
        "sanity-icons" => Port {
            id: "com.tezbar.native.sanity-icons",
            commands: &["index"],
        },
        "noun-project" => Port {
            id: "com.tezbar.native.noun-project",
            commands: &["index"],
        },
        "brand-fetch" => Port {
            id: "com.tezbar.native.brand-fetch",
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
                "lucide-animated" => lucide_animated::handle(ctx, command, op, payload, state).await,
                "bootstrap-icons" => bootstrap_icons::handle(ctx, command, op, payload, state).await,
                "lobehub-icons" => lobehub_icons::handle(ctx, command, op, payload, state).await,
                "selfh-st-icons" => selfh_st_icons::handle(ctx, command, op, payload, state).await,
                "soaring-symbols" => soaring_symbols::handle(ctx, command, op, payload, state).await,
                "fontshare" => fontshare::handle(ctx, command, op, payload, state).await,
                "figma-shortcuts" => figma_shortcuts::handle(ctx, command, op, payload, state).await,
                "sanity-icons" => sanity_icons::handle(ctx, command, op, payload, state).await,
                "noun-project" => noun_project::handle(ctx, command, op, payload, state).await,
                "brand-fetch" => brand_fetch::handle(ctx, command, op, payload, state).await,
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
