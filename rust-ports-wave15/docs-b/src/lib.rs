mod code_wiki;
mod zread_ai;
mod craft_cms_docs;
mod cocart_docs;
mod pianoman;
mod nodebookmd;
mod reka_ui;
mod frc_programming;
mod aqua_registry_search;
mod pele;
mod shared;

/// The page in the browser window behind Tezbar.
#[path = "../../../rust-ports-wave13/web-links/src/wayback_machine/tab.rs"]
mod tab;

/// Starts a program that stays open after the command.
#[cfg(windows)]
#[path = "../../../rust-ports-wave13/file-tools/src/detached.rs"]
mod detached;

use serde_json::{json, Value};
use tezbar_port_kit::reply;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "code-wiki" => Port {
            id: "com.tezbar.native.code-wiki",
            commands: &["open-page", "search-repos"],
        },
        "zread-ai" => Port {
            id: "com.tezbar.native.zread-ai",
            commands: &["open-page", "trending-repositories"],
        },
        "craft-cms-docs" => Port {
            id: "com.tezbar.native.craft-cms-docs",
            commands: &["search-docs", "search-plugins"],
        },
        "cocart-docs" => Port {
            id: "com.tezbar.native.cocart-docs",
            commands: &["search-docs", "browse-endpoints", "search-hooks-filters", "search-error-codes", "recent-docs", "quick-links", "whats-new", "menu-bar"],
        },
        "pianoman" => Port {
            id: "com.tezbar.native.pianoman",
            commands: &["pianoman-chord"],
        },
        "nodebookmd" => Port {
            id: "com.tezbar.native.nodebookmd",
            commands: &["search"],
        },
        "reka-ui" => Port {
            id: "com.tezbar.native.reka-ui",
            commands: &["search-components"],
        },
        "frc-programming" => Port {
            id: "com.tezbar.native.frc-programming",
            commands: &["wpilib-java-documentation", "wpilib-cpp-documentation", "status-light-reference", "frc-unit-converter"],
        },
        "aqua-registry-search" => Port {
            id: "com.tezbar.native.aqua-registry-search",
            commands: &["search-aqua-registry"],
        },
        "pele" => Port {
            id: "com.tezbar.native.pele",
            commands: &["pele"],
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

    fn initialize<'a>(&'a self, _ctx: &'a ExtensionContext) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move { Ok(json!({"ready": true})) })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "cocart-docs" => cocart_docs::background_activate(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "cocart-docs" => cocart_docs::background_event(ctx, params).await,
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
                "code-wiki" => code_wiki::handle(ctx, command, op, payload, state).await,
                "zread-ai" => zread_ai::handle(ctx, command, op, payload, state).await,
                "craft-cms-docs" => craft_cms_docs::handle(ctx, command, op, payload, state).await,
                "cocart-docs" => cocart_docs::handle(ctx, command, op, payload, state).await,
                "pianoman" => pianoman::handle(ctx, command, op, payload, state).await,
                "nodebookmd" => nodebookmd::handle(ctx, command, op, payload, state).await,
                "reka-ui" => reka_ui::handle(ctx, command, op, payload, state).await,
                "frc-programming" => frc_programming::handle(ctx, command, op, payload, state).await,
                "aqua-registry-search" => aqua_registry_search::handle(ctx, command, op, payload, state).await,
                "pele" => pele::handle(ctx, command, op, payload, state).await,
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
