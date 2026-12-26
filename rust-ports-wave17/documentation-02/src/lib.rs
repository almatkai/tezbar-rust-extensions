mod code_smells;
mod backstage;
mod dotnet_api_browser;
mod zod_documentation;
mod primer;
mod serverless_framework_docs;
mod mandarin_chinese_dictionary;
mod axios_docs;
mod directus;
mod r_pkg_search;
mod trek;
mod omg_lol;
mod improvmx;
mod kit;
mod public;
mod secrets;
mod signin;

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
        "code-smells" => Port {
            id: "com.tezbar.native.code-smells",
            commands: &["index"],
        },
        "backstage" => Port {
            id: "com.tezbar.native.backstage",
            commands: &["search-components"],
        },
        "dotnet-api-browser" => Port {
            id: "com.tezbar.native.dotnet-api-browser",
            commands: &["index"],
        },
        "zod-documentation" => Port {
            id: "com.tezbar.native.zod-documentation",
            commands: &["search-documentation"],
        },
        "primer" => Port {
            id: "com.tezbar.native.primer",
            commands: &["index"],
        },
        "serverless-framework-docs" => Port {
            id: "com.tezbar.native.serverless-framework-docs",
            commands: &["index"],
        },
        "mandarin-chinese-dictionary" => Port {
            id: "com.tezbar.native.mandarin-chinese-dictionary",
            commands: &["find-textual-definition"],
        },
        "axios-docs" => Port {
            id: "com.tezbar.native.axios-docs",
            commands: &["index"],
        },
        "directus" => Port {
            id: "com.tezbar.native.directus",
            commands: &["directus"],
        },
        "r-pkg-search" => Port {
            id: "com.tezbar.native.r-pkg-search",
            commands: &["index"],
        },
        "trek" => Port {
            id: "com.tezbar.native.trek",
            commands: &["view-all-basecamps", "view-projects", "quick-create-todo", "create-todo-default-list", "create-todo", "schedule-meeting"],
        },
        "omg-lol" => Port {
            id: "com.tezbar.native.omg-lol",
            commands: &["create-paste", "create-paste-clipboard", "view-pastebin", "create-purl", "view-purls", "create-status", "view-statuses"],
        },
        "improvmx" => Port {
            id: "com.tezbar.native.improvmx",
            commands: &["create-masked-email-address", "add-domain", "create-alias", "create-smtp-credentials", "open-dashboard", "manage-domain-and-aliases"],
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
                "code-smells" => code_smells::handle(ctx, command, op, payload, state).await,
                "backstage" => backstage::handle(ctx, command, op, payload, state).await,
                "dotnet-api-browser" => dotnet_api_browser::handle(ctx, command, op, payload, state).await,
                "zod-documentation" => zod_documentation::handle(ctx, command, op, payload, state).await,
                "primer" => primer::handle(ctx, command, op, payload, state).await,
                "serverless-framework-docs" => serverless_framework_docs::handle(ctx, command, op, payload, state).await,
                "mandarin-chinese-dictionary" => mandarin_chinese_dictionary::handle(ctx, command, op, payload, state).await,
                "axios-docs" => axios_docs::handle(ctx, command, op, payload, state).await,
                "directus" => directus::handle(ctx, command, op, payload, state).await,
                "r-pkg-search" => r_pkg_search::handle(ctx, command, op, payload, state).await,
                "trek" => trek::handle(ctx, command, op, payload, state).await,
                "omg-lol" => omg_lol::handle(ctx, command, op, payload, state).await,
                "improvmx" => improvmx::handle(ctx, command, op, payload, state).await,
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
