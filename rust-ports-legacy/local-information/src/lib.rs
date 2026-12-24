pub mod core;
pub mod hash;
pub mod installed;
pub mod media;
pub mod myip;
pub mod quit;
mod safe_fs;

use serde_json::{json, Map, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use uuid::Uuid;

const RUN: &str = "extension:run-command";
const REFRESH: &str = "extension:refresh-session";
const SEARCH: &str = "extension:search-text-changed";
const ACTION: &str = "extension:invoke-action";
const DISPOSE: &str = "extension:dispose-session";

fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type":kind,"props":props,"children":children})
}

fn row(id: &str, title: &str, subtitle: &str, actions: Vec<String>) -> Value {
    node(
        "List.Item",
        json!({"id":id,"title":title,"subtitle":subtitle,"actionIds":actions}),
        vec![],
    )
}

fn empty(title: &str) -> Value {
    node("List.EmptyView", json!({"title":title}), vec![])
}

fn text<'a>(value: &'a Value, field: &str) -> &'a str {
    value[field].as_str().unwrap_or_default()
}

fn route<'a>(state: &'a Value, request: &Value) -> Result<&'a Value, String> {
    state["actions"]
        .get(text(request, "actionId"))
        .ok_or_else(|| "Action is no longer available".into())
}

#[derive(Default)]
struct View {
    actions: Vec<Value>,
    routes: Map<String, Value>,
}

impl View {
    fn action(&mut self, title: &str, operation: &str, data: Value) -> String {
        self.add(title, "Action", operation, data)
    }

    fn add(&mut self, title: &str, kind: &str, operation: &str, data: Value) -> String {
        let id = Uuid::new_v4().to_string();
        self.actions
            .push(json!({"id":id,"title":title,"kind":kind}));
        self.routes
            .insert(id.clone(), json!({"operation":operation,"data":data}));
        id
    }

    fn finish(self, state: &mut Value, title: &str, root: Value) -> Value {
        state["actions"] = Value::Object(self.routes);
        sdk::view(title, root, self.actions)
    }
}

fn list(query: &str, placeholder: &str, rows: Vec<Value>) -> Value {
    node(
        "List",
        json!({"searchText":query,"searchBarPlaceholder":placeholder,"filtering":false,"__hasServerSearch":true}),
        rows,
    )
}

fn granted(ctx: &ExtensionContext, method: &str) -> bool {
    ctx.granted_capabilities.contains(method)
}

async fn fixture_service(ctx: &ExtensionContext, method: &str, params: Value) -> CoreResult {
    if !granted(ctx, method) {
        return Err("Synthetic service was not granted".into());
    }
    // The SDK has a closed wire allowlist. Only the fake host interprets
    // this payload on the read-only method. Neither grant ships in a manifest.
    ctx.host(
        "host.apps.list",
        json!({"fixtureMethod":method,"fixtureParams":params}),
    )
    .await
}

async fn effect(ctx: &ExtensionContext, method: &str, params: Value) -> CoreResult {
    let result = ctx.host(method, params).await?;
    if result == false || result["ok"] == false || result["success"] == false {
        return Err("The host could not complete the action".into());
    }
    Ok(sdk::unchanged())
}

async fn copy(ctx: &ExtensionContext, value: &Value) -> CoreResult {
    effect(ctx, "host.clipboard.write", json!({"text":value})).await
}
