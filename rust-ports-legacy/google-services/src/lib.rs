mod drive;
mod meet;
mod oauth;
mod storage;

use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

const RUN: &str = "extension:run-command";
const ACTION: &str = "extension:invoke-action";
const SEARCH: &str = "extension:search-text-changed";
const REFRESH: &str = "extension:refresh-session";
const DISPOSE: &str = "extension:dispose-session";

pub async fn run_meet() -> Result<(), String> {
    tezbar_visible_replies::serve(meet::Meet::new()?).await
}

pub async fn run_drive() -> Result<(), String> {
    tezbar_visible_replies::serve(drive::Drive::default()).await
}

fn text<'a>(data: &'a Value, key: &str) -> &'a str {
    data[key].as_str().unwrap_or_default()
}

fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type":kind,"props":props,"children":children})
}

fn action(id: &str, title: &str) -> Value {
    json!({"id":id,"title":title,"kind":"action"})
}

fn row(id: &str, title: &str, subtitle: &str, ids: Vec<String>) -> Value {
    node(
        "List.Item",
        json!({"id":id,"title":title,"subtitle":subtitle,"actionIds":ids}),
        vec![],
    )
}

fn detail(title: &str, description: &str, actions: Vec<Value>) -> Value {
    sdk::view(
        title,
        node("Detail", json!({"markdown":description}), vec![]),
        actions,
    )
}

fn toast(mut reply: Value, success: bool, title: &str, message: &str) -> Value {
    reply["effects"] = json!([{
        "kind":"toast",
        "style":if success {"success"} else {"failure"},
        "title":title,
        "message":message
    }]);
    reply
}

async fn host(ctx: &ExtensionContext, method: &str, params: Value) -> CoreResult {
    let reply = ctx.host(method, params).await?;
    if reply == false || reply["ok"] == false || reply["success"] == false {
        return Err("Tezbar could not complete the desktop action.".into());
    }
    Ok(reply)
}
