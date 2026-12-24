pub mod microphone;
pub mod system;

use serde_json::{json, Value};
use tezbar_extension_sdk::{no_view, ExtensionContext};

const RUN: &str = "extension:run-command";
const ACTION: &str = "extension:invoke-action";
const REFRESH: &str = "extension:refresh-session";
const VERSION: &str = if cfg!(feature = "fixture") {
    concat!(env!("CARGO_PKG_VERSION"), "-fixture")
} else {
    env!("CARGO_PKG_VERSION")
};

fn feedback(style: &str, title: &str, detail: Option<String>) -> Value {
    let mut result = no_view(title);
    result["effects"] = json!([{"kind":"toast","style":style,"title":title,"message":detail}]);
    result
}

async fn confirm(ctx: &ExtensionContext, message: &str, action: &str) -> Result<bool, String> {
    let reply = ctx
        .host(
            "host.dialog.confirm",
            json!({
                "title": message, "message": message, "buttons": ["Cancel", action],
                "defaultId": 0, "cancelId": 0, "type": "warning"
            }),
        )
        .await?;
    Ok(reply["response"].as_u64() == Some(1) && reply["status"] != "cancelled")
}

fn acknowledged(reply: &Value) -> bool {
    reply == true || reply["ok"] == true
}

async fn before_effect(ctx: &ExtensionContext) -> Result<(), String> {
    tokio::select! {
        biased;
        _ = ctx.cancelled() => Err("Operation cancelled".into()),
        _ = tokio::task::yield_now() => Ok(()),
    }
}
