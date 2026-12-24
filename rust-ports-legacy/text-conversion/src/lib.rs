pub mod encoding;
pub mod type_snob;

use serde_json::{json, Value};
use tezbar_extension_sdk::CoreResult;

const RUN: &str = "extension:run-command";

fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type": kind, "props": props, "children": children})
}

fn acknowledged(reply: CoreResult, failure: &str) -> Result<(), String> {
    match reply? {
        value if value == false || value["ok"] == false || value["success"] == false => {
            Err(failure.into())
        }
        _ => Ok(()),
    }
}

fn toast(mut reply: Value, style: &str, title: &str, message: &str) -> Value {
    reply["effects"] = json!([{
        "kind": "toast", "style": style, "title": title, "message": message
    }]);
    reply
}
