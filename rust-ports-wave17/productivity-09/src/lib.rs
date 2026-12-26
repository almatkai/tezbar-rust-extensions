mod kit;
mod ray_boop;
mod excel_formula_beautifier;
mod u301_url_shortener;
mod evaluate_math_expression;
mod smart_reply;
mod figlet;
mod intention_clarifier;
mod markdown_slides;
mod nowledge_mem;
mod savvycal;
mod open_latest_url_from_clipboard;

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
        "ray-boop" => Port {
            id: "com.tezbar.native.ray-boop",
            commands: &["boop-scripts"],
        },
        "excel-formula-beautifier" => Port {
            id: "com.tezbar.native.excel-formula-beautifier",
            commands: &["excel-beautifier-clipboard", "excel-beautifier-form"],
        },
        "u301-url-shortener" => Port {
            id: "com.tezbar.native.u301-url-shortener",
            commands: &["shorten-url-from-clipboard", "shorten-selected-text", "index"],
        },
        "evaluate-math-expression" => Port {
            id: "com.tezbar.native.evaluate-math-expression",
            commands: &["evaluate-math-expression"],
        },
        "smart-reply" => Port {
            id: "com.tezbar.native.smart-reply",
            commands: &["generate-reply"],
        },
        "figlet" => Port {
            id: "com.tezbar.native.figlet",
            commands: &["copy-figlet", "paste-figlet"],
        },
        "intention-clarifier" => Port {
            id: "com.tezbar.native.intention-clarifier",
            commands: &["clarify-intention", "select-moods"],
        },
        "markdown-slides" => Port {
            id: "com.tezbar.native.markdown-slides",
            commands: &["preview-markdown-slides", "select-markdown-presentation", "create-markdown-presentation", "generate-markdown-slides"],
        },
        "nowledge-mem" => Port {
            id: "com.tezbar.native.nowledge-mem",
            commands: &["search-memories", "add-memory", "working-memory", "edit-working-memory"],
        },
        "savvycal" => Port {
            id: "com.tezbar.native.savvycal",
            commands: &["listSchedulingLinks"],
        },
        "open-latest-url-from-clipboard" => Port {
            id: "com.tezbar.native.open-latest-url-from-clipboard",
            commands: &["open-latest-url-from-clipboard", "open-selected-url"],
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
                "ray-boop" => ray_boop::handle(ctx, command, op, payload, state).await,
                "excel-formula-beautifier" => excel_formula_beautifier::handle(ctx, command, op, payload, state).await,
                "u301-url-shortener" => u301_url_shortener::handle(ctx, command, op, payload, state).await,
                "evaluate-math-expression" => evaluate_math_expression::handle(ctx, command, op, payload, state).await,
                "smart-reply" => smart_reply::handle(ctx, command, op, payload, state).await,
                "figlet" => figlet::handle(ctx, command, op, payload, state).await,
                "intention-clarifier" => intention_clarifier::handle(ctx, command, op, payload, state).await,
                "markdown-slides" => markdown_slides::handle(ctx, command, op, payload, state).await,
                "nowledge-mem" => nowledge_mem::handle(ctx, command, op, payload, state).await,
                "savvycal" => savvycal::handle(ctx, command, op, payload, state).await,
                "open-latest-url-from-clipboard" => open_latest_url_from_clipboard::handle(ctx, command, op, payload, state).await,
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
