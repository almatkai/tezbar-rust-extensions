mod bintools;
mod regex_repl;
mod conventional_commits;
mod commitlint;
mod slugify;
mod percentage_calculator;
mod cidr;
mod codeblocks;
mod array_this;
mod table_converter;
mod sql_format;
mod typescript_mock_generator;
#[path = "1loc.rs"]
mod x1loc;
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
        "bintools" => Port {
            id: "com.tezbar.native.bintools",
            commands: &["index"],
        },
        "regex-repl" => Port {
            id: "com.tezbar.native.regex-repl",
            commands: &["create-and-test-regex"],
        },
        "conventional-commits" => Port {
            id: "com.tezbar.native.conventional-commits",
            commands: &["index", "commit-message-structure"],
        },
        "commitlint" => Port {
            id: "com.tezbar.native.commitlint",
            commands: &["index"],
        },
        "slugify" => Port {
            id: "com.tezbar.native.slugify",
            commands: &["index", "slugify"],
        },
        "percentage-calculator" => Port {
            id: "com.tezbar.native.percentage-calculator",
            commands: &["percentage-calculator"],
        },
        "cidr" => Port {
            id: "com.tezbar.native.cidr",
            commands: &["cidr-to-ip-range", "ip-range-to-cidr"],
        },
        "codeblocks" => Port {
            id: "com.tezbar.native.codeblocks",
            commands: &["index"],
        },
        "array-this" => Port {
            id: "com.tezbar.native.array-this",
            commands: &["index"],
        },
        "table-converter" => Port {
            id: "com.tezbar.native.table-converter",
            commands: &["universal-table-converter"],
        },
        "sql-format" => Port {
            id: "com.tezbar.native.sql-format",
            commands: &["formatClipboard", "formatSelection", "index", "formatSelectionAndPreview"],
        },
        "typescript-mock-generator" => Port {
            id: "com.tezbar.native.typescript-mock-generator",
            commands: &["index"],
        },
        "1loc" => Port {
            id: "com.tezbar.native.1loc",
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
                "bintools" => bintools::handle(ctx, command, op, payload, state).await,
                "regex-repl" => regex_repl::handle(ctx, command, op, payload, state).await,
                "conventional-commits" => conventional_commits::handle(ctx, command, op, payload, state).await,
                "commitlint" => commitlint::handle(ctx, command, op, payload, state).await,
                "slugify" => slugify::handle(ctx, command, op, payload, state).await,
                "percentage-calculator" => percentage_calculator::handle(ctx, command, op, payload, state).await,
                "cidr" => cidr::handle(ctx, command, op, payload, state).await,
                "codeblocks" => codeblocks::handle(ctx, command, op, payload, state).await,
                "array-this" => array_this::handle(ctx, command, op, payload, state).await,
                "table-converter" => table_converter::handle(ctx, command, op, payload, state).await,
                "sql-format" => sql_format::handle(ctx, command, op, payload, state).await,
                "typescript-mock-generator" => typescript_mock_generator::handle(ctx, command, op, payload, state).await,
                "1loc" => x1loc::handle(ctx, command, op, payload, state).await,
                _ => Err("Unknown extension".into()),
            };
            reply::settle(before, state, result)
        })
    }
}

pub async fn run(slug: &'static str) -> Result<(), String> {
    // RegEx REPL starts itself once per search, so that an endless one can be stopped.
    if slug == "regex-repl" && std::env::args().nth(1).as_deref() == Some(regex_repl::SEARCH) {
        return regex_repl::search_process();
    }
    let port = port(slug).ok_or("Unknown extension")?;
    sdk::serve(Adapter(slug, port)).await
}
