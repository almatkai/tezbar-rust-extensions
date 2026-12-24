pub mod calendar;
pub mod copy_path;
pub mod timezone;
pub mod unix_timestamp;

use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};

const RUN: &str = "extension:run-command";
const ACTION: &str = "extension:invoke-action";

fn pref_flag(prefs: &Value, key: &str, default: bool) -> bool {
    match &prefs[key] {
        Value::Bool(value) => *value,
        Value::String(value) if value == "true" => true,
        Value::String(value) if value == "false" => false,
        _ => default,
    }
}

fn accepted(result: &Value) -> bool {
    result != &Value::Bool(false) && result["ok"] != false && result["success"] != false
}

async fn copy(ctx: &ExtensionContext, text: &str) -> Result<(), String> {
    if accepted(&sdk::copy(ctx, text).await?) {
        Ok(())
    } else {
        Err("Tezbar could not write to the clipboard.".into())
    }
}

fn message(mut response: Value, message: &str) -> Value {
    response["message"] = json!(message);
    response
}
