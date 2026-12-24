mod docs;
mod feed;
mod html;
mod literal;
mod markdown;
mod search;
mod helm_docs;
mod laravel_nova;
mod inertiajs_documentation;
mod laracasts;
mod shopify_developer_changelog;
mod pestphp_documentation;
mod chakra_ui_docs;
mod radix;
mod antd_open_browser;
mod framer_motion;
mod terraform_doc;
mod linux_command;
mod figma_learn_companion;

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
        "helm-docs" => Port {
            id: "com.tezbar.native.helm-docs",
            commands: &["index"],
        },
        "laravel-nova" => Port {
            id: "com.tezbar.native.laravel-nova",
            commands: &["nova"],
        },
        "inertiajs-documentation" => Port {
            id: "com.tezbar.native.inertiajs-documentation",
            commands: &["inertiajs"],
        },
        "laracasts" => Port {
            id: "com.tezbar.native.laracasts",
            commands: &["laracasts"],
        },
        "shopify-developer-changelog" => Port {
            id: "com.tezbar.native.shopify-developer-changelog",
            commands: &["shopify-changelog"],
        },
        "pestphp-documentation" => Port {
            id: "com.tezbar.native.pestphp-documentation",
            commands: &["pestphp"],
        },
        "chakra-ui-docs" => Port {
            id: "com.tezbar.native.chakra-ui-docs",
            commands: &["get-started", "styled-system", "components", "hooks"],
        },
        "radix" => Port {
            id: "com.tezbar.native.radix",
            commands: &["colors", "primitives", "themes"],
        },
        "antd-open-browser" => Port {
            id: "com.tezbar.native.antd-open-browser",
            commands: &["index"],
        },
        "framer-motion" => Port {
            id: "com.tezbar.native.framer-motion",
            commands: &["index", "utilities"],
        },
        "terraform-doc" => Port {
            id: "com.tezbar.native.terraform-doc",
            commands: &["list_providers", "list_history"],
        },
        "linux-command" => Port {
            id: "com.tezbar.native.linux-command",
            commands: &["index"],
        },
        "figma-learn-companion" => Port {
            id: "com.tezbar.native.figma-learn-companion",
            commands: &["search", "updates"],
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
                "helm-docs" => helm_docs::handle(ctx, command, op, payload, state).await,
                "laravel-nova" => laravel_nova::handle(ctx, command, op, payload, state).await,
                "inertiajs-documentation" => inertiajs_documentation::handle(ctx, command, op, payload, state).await,
                "laracasts" => laracasts::handle(ctx, command, op, payload, state).await,
                "shopify-developer-changelog" => shopify_developer_changelog::handle(ctx, command, op, payload, state).await,
                "pestphp-documentation" => pestphp_documentation::handle(ctx, command, op, payload, state).await,
                "chakra-ui-docs" => chakra_ui_docs::handle(ctx, command, op, payload, state).await,
                "radix" => radix::handle(ctx, command, op, payload, state).await,
                "antd-open-browser" => antd_open_browser::handle(ctx, command, op, payload, state).await,
                "framer-motion" => framer_motion::handle(ctx, command, op, payload, state).await,
                "terraform-doc" => terraform_doc::handle(ctx, command, op, payload, state).await,
                "linux-command" => linux_command::handle(ctx, command, op, payload, state).await,
                "figma-learn-companion" => figma_learn_companion::handle(ctx, command, op, payload, state).await,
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
