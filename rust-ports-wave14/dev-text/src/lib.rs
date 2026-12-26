mod string_formatter;
mod trimmy;
mod clean_agent_text;
mod bash_commands;
mod choose_a_license;
mod bit_parser;
mod easyvariable;
mod better_json;
mod url_designer;
mod composerize;
mod shared;
mod tree;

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
        "string-formatter" => Port {
            id: "com.tezbar.native.string-formatter",
            commands: &["format-string"],
        },
        "trimmy" => Port {
            id: "com.tezbar.native.trimmy",
            commands: &["trim", "trim-and-paste", "preview-trim"],
        },
        "clean-agent-text" => Port {
            id: "com.tezbar.native.clean-agent-text",
            commands: &["clean"],
        },
        "bash-commands" => Port {
            id: "com.tezbar.native.bash-commands",
            commands: &["search-bash-commands"],
        },
        "choose-a-license" => Port {
            id: "com.tezbar.native.choose-a-license",
            commands: &["index"],
        },
        "bit-parser" => Port {
            id: "com.tezbar.native.bit-parser",
            commands: &["parse-bit"],
        },
        "easyvariable" => Port {
            id: "com.tezbar.native.easyvariable",
            commands: &["named"],
        },
        "better-json" => Port {
            id: "com.tezbar.native.better-json",
            commands: &["better-json"],
        },
        "url-designer" => Port {
            id: "com.tezbar.native.url-designer",
            commands: &["create-prompt"],
        },
        "composerize" => Port {
            id: "com.tezbar.native.composerize",
            commands: &["docker-to-compose", "compose-to-docker"],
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
            "easyvariable" => "0.1.1",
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
                "string-formatter" => string_formatter::handle(ctx, command, op, payload, state).await,
                "trimmy" => trimmy::handle(ctx, command, op, payload, state).await,
                "clean-agent-text" => clean_agent_text::handle(ctx, command, op, payload, state).await,
                "bash-commands" => bash_commands::handle(ctx, command, op, payload, state).await,
                "choose-a-license" => choose_a_license::handle(ctx, command, op, payload, state).await,
                "bit-parser" => bit_parser::handle(ctx, command, op, payload, state).await,
                "easyvariable" => easyvariable::handle(ctx, command, op, payload, state).await,
                "better-json" => better_json::handle(ctx, command, op, payload, state).await,
                "url-designer" => url_designer::handle(ctx, command, op, payload, state).await,
                "composerize" => composerize::handle(ctx, command, op, payload, state).await,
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
