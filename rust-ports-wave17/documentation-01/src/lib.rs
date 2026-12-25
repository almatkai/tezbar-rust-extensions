mod docsearch;
mod deepwiki;
mod kit;
mod statamic_docs;
mod tab;
mod parrot_translate;
mod search_shopify_liquid_documentation;
mod http_mime;
mod raycast_manual;
mod mldocs;
mod chatwith;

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
        "docsearch" => Port {
            id: "com.tezbar.native.docsearch",
            commands: &["antd", "antdv", "apollo", "arthas", "astro", "bootstrap", "clerk", "dubbo", "echarts", "flet", "gitbook", "homebrew", "ipfs", "laravel", "nuxt", "nvchad", "pnpm", "prettier", "rsshub", "raycast", "react", "react_bootstrap", "react_native", "remix", "slidev", "taro", "supabase", "tailwindcss", "tauri", "unidata", "vite", "vitest", "vue_router", "vue", "vueuse", "vuepress", "elementplus", "neovim", "less", "sass", "deno", "typescript", "nextjs", "masstransit", "pinia"],
        },
        "deepwiki" => Port {
            id: "com.tezbar.native.deepwiki",
            commands: &["open-deepwiki", "search-deepwiki", "crawl-deepwiki-docs"],
        },
        "statamic-docs" => Port {
            id: "com.tezbar.native.statamic-docs",
            commands: &["statamic"],
        },
        "parrot-translate" => Port {
            id: "com.tezbar.native.parrot-translate",
            commands: &["parrot"],
        },
        "search-shopify-liquid-documentation" => Port {
            id: "com.tezbar.native.search-shopify-liquid-documentation",
            commands: &["index"],
        },
        "http-mime" => Port {
            id: "com.tezbar.native.http-mime",
            commands: &["index"],
        },
        "raycast-manual" => Port {
            id: "com.tezbar.native.raycast-manual",
            commands: &["search-raycast-manual"],
        },
        "mldocs" => Port {
            id: "com.tezbar.native.mldocs",
            commands: &["tf", "torch", "pandas", "sklearn", "numpy", "matplotlib", "seaborn", "statsmodels"],
        },
        "chatwith" => Port {
            id: "com.tezbar.native.chatwith",
            commands: &["ask"],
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
            "parrot-translate" | "docsearch" | "statamic-docs" => "0.1.1",
            _ => env!("CARGO_PKG_VERSION"),
        }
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
                "docsearch" => docsearch::handle(ctx, command, op, payload, state).await,
                "deepwiki" => deepwiki::handle(ctx, command, op, payload, state).await,
                "statamic-docs" => statamic_docs::handle(ctx, command, op, payload, state).await,
                "parrot-translate" => parrot_translate::handle(ctx, command, op, payload, state).await,
                "search-shopify-liquid-documentation" => search_shopify_liquid_documentation::handle(ctx, command, op, payload, state).await,
                "http-mime" => http_mime::handle(ctx, command, op, payload, state).await,
                "raycast-manual" => raycast_manual::handle(ctx, command, op, payload, state).await,
                "mldocs" => mldocs::handle(ctx, command, op, payload, state).await,
                "chatwith" => chatwith::handle(ctx, command, op, payload, state).await,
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
