mod docs;
mod html;
mod markdown;
mod svelte_docs;
mod prisma_docs_search;
mod playwright_docs;
mod dbt_documentation;
mod sql_reference_search;
mod rust_docs;
mod devenv_docs;
mod fumadocs;
mod webglossary_search;
mod typst_universe;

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
        "svelte-docs" => Port {
            id: "com.tezbar.native.svelte-docs",
            commands: &["index", "cli"],
        },
        "prisma-docs-search" => Port {
            id: "com.tezbar.native.prisma-docs-search",
            commands: &["prisma-docs-search"],
        },
        "playwright-docs" => Port {
            id: "com.tezbar.native.playwright-docs",
            commands: &["playwright-docs"],
        },
        "dbt-documentation" => Port {
            id: "com.tezbar.native.dbt-documentation",
            commands: &["index"],
        },
        "sql-reference-search" => Port {
            id: "com.tezbar.native.sql-reference-search",
            commands: &["sql-lookup"],
        },
        "rust-docs" => Port {
            id: "com.tezbar.native.rust-docs",
            commands: &["search-std"],
        },
        "devenv-docs" => Port {
            id: "com.tezbar.native.devenv-docs",
            commands: &["search-devenv-docs"],
        },
        "fumadocs" => Port {
            id: "com.tezbar.native.fumadocs",
            commands: &["search-documentation", "manage-docs"],
        },
        "webglossary-search" => Port {
            id: "com.tezbar.native.webglossary-search",
            commands: &["search-webglossary"],
        },
        "typst-universe" => Port {
            id: "com.tezbar.native.typst-universe",
            commands: &["search-typst-universe"],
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
                "svelte-docs" => svelte_docs::handle(ctx, command, op, payload, state).await,
                "prisma-docs-search" => prisma_docs_search::handle(ctx, command, op, payload, state).await,
                "playwright-docs" => playwright_docs::handle(ctx, command, op, payload, state).await,
                "dbt-documentation" => dbt_documentation::handle(ctx, command, op, payload, state).await,
                "sql-reference-search" => sql_reference_search::handle(ctx, command, op, payload, state).await,
                "rust-docs" => rust_docs::handle(ctx, command, op, payload, state).await,
                "devenv-docs" => devenv_docs::handle(ctx, command, op, payload, state).await,
                "fumadocs" => fumadocs::handle(ctx, command, op, payload, state).await,
                "webglossary-search" => webglossary_search::handle(ctx, command, op, payload, state).await,
                "typst-universe" => typst_universe::handle(ctx, command, op, payload, state).await,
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
