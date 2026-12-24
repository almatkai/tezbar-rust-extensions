use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

pub mod confetti;
pub mod granola;
pub mod podcasts;

const RUN: &str = "extension:run-command";
const REFRESH: &str = "extension:refresh-session";
const ACTION: &str = "extension:invoke-action";
const SEARCH: &str = "extension:search-text-changed";

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or("")
}

async fn effect(ctx: &ExtensionContext, method: &str, params: Value) -> CoreResult {
    let key = params["key"].clone();
    let reply = ctx.host(method, params).await?;
    let accepted = match method {
        "host.background.retain" => reply["retained"] == true && reply["key"] == key,
        "host.background.release" => reply["retained"] == false && reply["key"] == key,
        "host.window.visibility" => reply.is_null() || reply == true || reply["ok"] == true,
        _ => reply == true || reply["ok"] == true || reply["success"] == true,
    };
    if accepted {
        return Ok(reply);
    }
    Err(format!("{method} did not acknowledge the request"))
}

async fn installed(ctx: &ExtensionContext, bundle_id: &str) -> Result<bool, String> {
    let apps = ctx.host("host.apps.list", json!({})).await?;
    let apps = apps.as_array().ok_or("Invalid application inventory")?;
    Ok(apps
        .iter()
        .any(|app| text(app, "bundleId").eq_ignore_ascii_case(bundle_id)))
}

fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type":kind,"props":props,"children":children})
}

#[cfg(feature = "protocol-fixtures")]
fn record_effect(value: Value) -> Result<(), String> {
    use std::io::Write;
    let path =
        std::env::var_os("TEZBAR_COMPANION_EFFECTS").ok_or("Synthetic effect path required")?;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|_| "Cannot write synthetic effect")?;
    writeln!(file, "{value}").map_err(|_| "Cannot write synthetic effect".into())
}
