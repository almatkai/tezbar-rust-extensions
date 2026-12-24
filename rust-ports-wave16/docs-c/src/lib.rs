mod algolia;
mod docs;
mod html;
mod markdown;
mod menu;
mod typescript_documentation_search;
mod php_docs;
mod apple_developer_docs;
mod swift_evolution;
mod mui_documentation;
mod vuejs_documentation;
mod github_cli_manual;
mod search_astro_docs;
mod wordpress_docs;
mod discordjs_documentation;
mod dotnet_docs_search;
mod wcag;
mod kubernetes_docs;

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
        "typescript-documentation-search" => Port {
            id: "com.tezbar.native.typescript-documentation-search",
            commands: &["index"],
        },
        "php-docs" => Port {
            id: "com.tezbar.native.php-docs",
            commands: &["php"],
        },
        "apple-developer-docs" => Port {
            id: "com.tezbar.native.apple-developer-docs",
            commands: &["index"],
        },
        "swift-evolution" => Port {
            id: "com.tezbar.native.swift-evolution",
            commands: &["index"],
        },
        "mui-documentation" => Port {
            id: "com.tezbar.native.mui-documentation",
            commands: &["index"],
        },
        "vuejs-documentation" => Port {
            id: "com.tezbar.native.vuejs-documentation",
            commands: &["index"],
        },
        "github-cli-manual" => Port {
            id: "com.tezbar.native.github-cli-manual",
            commands: &["index"],
        },
        "search-astro-docs" => Port {
            id: "com.tezbar.native.search-astro-docs",
            commands: &["index"],
        },
        "wordpress-docs" => Port {
            id: "com.tezbar.native.wordpress-docs",
            commands: &["index"],
        },
        "discordjs-documentation" => Port {
            id: "com.tezbar.native.discordjs-documentation",
            commands: &["index"],
        },
        "dotnet-docs-search" => Port {
            id: "com.tezbar.native.dotnet-docs-search",
            commands: &["index"],
        },
        "wcag" => Port {
            id: "com.tezbar.native.wcag",
            commands: &["index"],
        },
        "kubernetes-docs" => Port {
            id: "com.tezbar.native.kubernetes-docs",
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
                "typescript-documentation-search" => typescript_documentation_search::handle(ctx, command, op, payload, state).await,
                "php-docs" => php_docs::handle(ctx, command, op, payload, state).await,
                "apple-developer-docs" => apple_developer_docs::handle(ctx, command, op, payload, state).await,
                "swift-evolution" => swift_evolution::handle(ctx, command, op, payload, state).await,
                "mui-documentation" => mui_documentation::handle(ctx, command, op, payload, state).await,
                "vuejs-documentation" => vuejs_documentation::handle(ctx, command, op, payload, state).await,
                "github-cli-manual" => github_cli_manual::handle(ctx, command, op, payload, state).await,
                "search-astro-docs" => search_astro_docs::handle(ctx, command, op, payload, state).await,
                "wordpress-docs" => wordpress_docs::handle(ctx, command, op, payload, state).await,
                "discordjs-documentation" => discordjs_documentation::handle(ctx, command, op, payload, state).await,
                "dotnet-docs-search" => dotnet_docs_search::handle(ctx, command, op, payload, state).await,
                "wcag" => wcag::handle(ctx, command, op, payload, state).await,
                "kubernetes-docs" => kubernetes_docs::handle(ctx, command, op, payload, state).await,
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
