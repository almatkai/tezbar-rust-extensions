use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

pub mod calendar;
pub mod flow;
mod native;
mod tray;
pub mod weather;

pub const RUN: &str = "extension:run-command";
pub const REFRESH: &str = "extension:refresh-session";
pub const ACTION: &str = "extension:invoke-action";
pub const SEARCH: &str = "extension:search-text-changed";

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn setting<'a>(prefs: &'a Value, key: &str, fallback: &'a str) -> &'a str {
    prefs[key].as_str().unwrap_or(fallback)
}

fn flag(prefs: &Value, key: &str, fallback: bool) -> bool {
    prefs[key].as_bool().unwrap_or(fallback)
}

async fn effect(ctx: &ExtensionContext, method: &str, params: Value) -> CoreResult {
    let reply = ctx.host(method, params).await?;
    if reply == false || reply["ok"] == false {
        return Err(format!("{} failed", method.trim_start_matches("host.")));
    }
    Ok(reply)
}

async fn confirm(
    ctx: &ExtensionContext,
    title: &str,
    message: &str,
    button: &str,
) -> Result<bool, String> {
    let reply = effect(
        ctx,
        "host.dialog.confirm",
        json!({
            "title": title, "message": message, "buttons": ["Cancel", button]
        }),
    )
    .await?;
    Ok(reply["response"].as_u64() == Some(1) || reply["confirmed"] == true)
}

async fn shell_open(ctx: &ExtensionContext, target: &str) -> CoreResult {
    effect(ctx, "host.shell.open", json!({"target": target})).await
}

async fn settings(ctx: &ExtensionContext) -> CoreResult {
    effect(
        ctx,
        "host.settings.open",
        json!({"section": "extensions"}),
    )
    .await
}

fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type": kind, "props": props, "children": children})
}

pub use native::serve as serve_native;
