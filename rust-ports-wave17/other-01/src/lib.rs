mod kit;
mod secrets;
mod stream;
mod tools;

mod lark;
mod flutter_documentation_search;
mod sketch;
mod feishu_document_creator;
mod lark_applink;
mod clash;
mod node_js_evaluate;
mod kubectx;
mod huggingcast;
mod binance;
mod color_hunt;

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
        "lark" => Port {
            id: "com.tezbar.native.lark",
            commands: &["search-docs", "search-minutes"],
        },
        "flutter-documentation-search" => Port {
            id: "com.tezbar.native.flutter-documentation-search",
            commands: &["index"],
        },
        "sketch" => Port {
            id: "com.tezbar.native.sketch",
            commands: &["searchDocuments", "searchProjects"],
        },
        "feishu-document-creator" => Port {
            id: "com.tezbar.native.feishu-document-creator",
            commands: &["docx", "base", "sheet", "mindnote"],
        },
        "lark-applink" => Port {
            id: "com.tezbar.native.lark-applink",
            commands: &["open_calender", "open_calender_account", "open_calender_create", "open_calender_view_meeting", "open_calender_view_week", "open_chat", "open_lark_app", "open_todo", "open_todo_tab_all", "open_todo_tab_assign_from_me", "open_todo_tab_followed"],
        },
        "clash" => Port {
            id: "com.tezbar.native.clash",
            commands: &["index", "mode"],
        },
        "node-js-evaluate" => Port {
            id: "com.tezbar.native.node-js-evaluate",
            commands: &["index"],
        },
        "kubectx" => Port {
            id: "com.tezbar.native.kubectx",
            commands: &["context"],
        },
        "huggingcast" => Port {
            id: "com.tezbar.native.huggingcast",
            commands: &["summarize", "ask-question", "conversations", "models", "import-data", "export-data"],
        },
        "binance" => Port {
            id: "com.tezbar.native.binance",
            commands: &["index"],
        },
        "color-hunt" => Port {
            id: "com.tezbar.native.color-hunt",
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
                "lark" => lark::handle(ctx, command, op, payload, state).await,
                "flutter-documentation-search" => flutter_documentation_search::handle(ctx, command, op, payload, state).await,
                "sketch" => sketch::handle(ctx, command, op, payload, state).await,
                "feishu-document-creator" => feishu_document_creator::handle(ctx, command, op, payload, state).await,
                "lark-applink" => lark_applink::handle(ctx, command, op, payload, state).await,
                "clash" => clash::handle(ctx, command, op, payload, state).await,
                "node-js-evaluate" => node_js_evaluate::handle(ctx, command, op, payload, state).await,
                "kubectx" => kubectx::handle(ctx, command, op, payload, state).await,
                "huggingcast" => huggingcast::handle(ctx, command, op, payload, state).await,
                "binance" => binance::handle(ctx, command, op, payload, state).await,
                "color-hunt" => color_hunt::handle(ctx, command, op, payload, state).await,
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
