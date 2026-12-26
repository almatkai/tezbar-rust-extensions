mod gitee;
mod quick_jump;
mod shopify_theme_resources;
mod cookie_string_parser;
mod lyne;
mod windmill;
mod sanity;
mod user_agent;
mod files;
mod kit;
mod secrets;
mod spring_initializr;
mod strftime_cheatsheet;
mod mongodb_objectid;
mod uk_bank_holidays;

use serde_json::Value;
use tezbar_port_kit::reply;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

/// The commands of an extension for a program that exists only on the Mac.
const fn mac_only(commands: &'static [&'static str]) -> &'static [&'static str] {
    if cfg!(target_os = "macos") {
        commands
    } else {
        &[]
    }
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "gitee" => Port {
            id: "com.tezbar.native.gitee",
            commands: &["my-issues", "my-repositories", "notifications", "search-repositories"],
        },
        "quick-jump" => Port {
            id: "com.tezbar.native.quick-jump",
            commands: &["search"],
        },
        "shopify-theme-resources" => Port {
            id: "com.tezbar.native.shopify-theme-resources",
            commands: &["index"],
        },
        "cookie-string-parser" => Port {
            id: "com.tezbar.native.cookie-string-parser",
            commands: &["index"],
        },
        "lyne" => Port {
            id: "com.tezbar.native.lyne",
            commands: mac_only(&["create-horizontal-lines", "create-vertical-lines", "create-rectangle"]),
        },
        "windmill" => Port {
            id: "com.tezbar.native.windmill",
            commands: &["viewFlows", "viewScripts", "viewApps", "manageWorkspaces"],
        },
        "sanity" => Port {
            id: "com.tezbar.native.sanity",
            commands: &["search-projects"],
        },
        "user-agent" => Port {
            id: "com.tezbar.native.user-agent",
            commands: &["parse-user-agent"],
        },
        "spring-initializr" => Port {
            id: "com.tezbar.native.spring-initializr",
            commands: &["spring-initializr"],
        },
        "strftime-cheatsheet" => Port {
            id: "com.tezbar.native.strftime-cheatsheet",
            commands: &["search-format-codes"],
        },
        "mongodb-objectid" => Port {
            id: "com.tezbar.native.mongodb-objectid",
            commands: &["convert-objectid-to-timestamp", "convert-timestamp-to-objectid"],
        },
        "uk-bank-holidays" => Port {
            id: "com.tezbar.native.uk-bank-holidays",
            commands: &["index", "next-holiday"],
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
                "gitee" => gitee::handle(ctx, command, op, payload, state).await,
                "quick-jump" => quick_jump::handle(ctx, command, op, payload, state).await,
                "shopify-theme-resources" => shopify_theme_resources::handle(ctx, command, op, payload, state).await,
                "cookie-string-parser" => cookie_string_parser::handle(ctx, command, op, payload, state).await,
                "lyne" => lyne::handle(ctx, command, op, payload, state).await,
                "windmill" => windmill::handle(ctx, command, op, payload, state).await,
                "sanity" => sanity::handle(ctx, command, op, payload, state).await,
                "user-agent" => user_agent::handle(ctx, command, op, payload, state).await,
                "spring-initializr" => spring_initializr::handle(ctx, command, op, payload, state).await,
                "strftime-cheatsheet" => strftime_cheatsheet::handle(ctx, command, op, payload, state).await,
                "mongodb-objectid" => mongodb_objectid::handle(ctx, command, op, payload, state).await,
                "uk-bank-holidays" => uk_bank_holidays::handle(ctx, command, op, payload, state).await,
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
