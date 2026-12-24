mod cheatsheets;
mod folders;
mod maps;
mod web;
mod wikipedia;

use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

const RUN: &str = "extension:run-command";
const SEARCH: &str = "extension:search-text-changed";
const ACTION: &str = "extension:invoke-action";

pub enum Port {
    Wikipedia,
    Maps,
    Folders,
    Cheatsheets,
}

impl Extension for Port {
    fn id(&self) -> &'static str {
        match self {
            Self::Wikipedia => "com.tezbar.native.wikipedia",
            Self::Maps => "com.tezbar.native.google-maps-search",
            Self::Folders => "com.tezbar.native.folder-search",
            Self::Cheatsheets => "com.tezbar.native.cheatsheets",
        }
    }

    fn version(&self) -> &'static str {
        "0.1.0"
    }

    fn commands(&self) -> &'static [&'static str] {
        match self {
            Self::Wikipedia => &["search-page", "open-page", "random-page", "featured-page"],
            Self::Maps => &["travelHome", "travelTo", "quickSearchMaps", "find"],
            Self::Folders => &["search", "move"],
            Self::Cheatsheets => &["show-cheatsheets"],
        }
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        operation: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if matches!(
                operation,
                "extension:refresh-session" | "extension:dispose-session"
            ) {
                return Ok(sdk::unchanged());
            }
            if !matches!(operation, RUN | SEARCH | ACTION) {
                return Err("Unsupported operation".into());
            }
            if operation == RUN {
                *state = json!({});
            }
            if operation == SEARCH && text(payload, "searchText").len() > 4096 {
                return Err("Search text is too long".into());
            }
            let action = if operation == ACTION {
                let id = text(payload, "actionId");
                let action = state["actions"]
                    .get(id)
                    .ok_or("Action is no longer available")?;
                (
                    text(action, "operation").to_owned(),
                    text(action, "value").to_owned(),
                )
            } else {
                (String::new(), String::new())
            };
            match self {
                Self::Wikipedia => {
                    wikipedia::handle(ctx, command, operation, payload, state, action).await
                }
                Self::Maps => maps::handle(ctx, command, operation, payload, state, action).await,
                Self::Folders => {
                    folders::handle(ctx, command, operation, payload, state, action).await
                }
                Self::Cheatsheets => {
                    cheatsheets::handle(operation, payload, state, action, ctx).await
                }
            }
        })
    }
}

pub async fn run(port: Port) -> Result<(), String> {
    tezbar_visible_replies::serve(port).await
}

type Action = (String, String);

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type":kind,"props":props,"children":children})
}

fn list_props(placeholder: &str, query: &str) -> Value {
    json!({"searchBarPlaceholder":placeholder,"searchText":query,"filtering":false,"__hasServerSearch":true})
}

fn option(kind: &str, value: &str, title: &str) -> Value {
    json!({"type":kind,"props":{"value":value,"title":title}})
}

fn empty(kind: &str, title: &str) -> Value {
    json!({"type":format!("{kind}.EmptyView"),"props":{"title":title}})
}

fn row(kind: &str, id: &str, title: &str, subtitle: &str, ids: Vec<String>) -> Value {
    json!({"type":format!("{kind}.Item"),"props":{"id":id,"title":title,"subtitle":subtitle,"actionIds":ids}})
}

#[derive(Default)]
struct View {
    actions: Vec<Value>,
    routes: serde_json::Map<String, Value>,
}

impl View {
    fn action(&mut self, title: &str, operation: &str, value: &str) -> String {
        self.action_kind(title, operation, value, "Action")
    }

    fn action_kind(&mut self, title: &str, operation: &str, value: &str, kind: &str) -> String {
        let id = self.callback(operation, value);
        self.actions
            .push(json!({"id":id,"title":title,"kind":kind}));
        id
    }

    fn callback(&mut self, operation: &str, value: &str) -> String {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = format!("a{}", NEXT.fetch_add(1, Ordering::Relaxed));
        self.routes
            .insert(id.clone(), json!({"operation":operation,"value":value}));
        id
    }

    fn finish(self, state: &mut Value, title: &str, root: Value) -> Value {
        state["actions"] = Value::Object(self.routes);
        sdk::view(title, root, self.actions)
    }
}

async fn effect(ctx: &ExtensionContext, operation: &str, value: &str) -> CoreResult {
    let reply = match operation {
        "open" => sdk::open(ctx, value).await?,
        "copy" => sdk::copy(ctx, value).await?,
        "reveal" => ctx.host("host.shell.reveal", json!({"path":value})).await?,
        _ => return Err("Unknown host action".into()),
    };
    if reply == false || reply["ok"] == false || reply["success"] == false {
        return Err("Tezbar could not complete the requested action".into());
    }
    Ok(sdk::unchanged())
}

async fn update_history(
    ctx: &ExtensionContext,
    store: &str,
    key: String,
    value: String,
    operation: &str,
    limit: usize,
) -> CoreResult {
    let operation = operation.to_owned();
    sdk::update_store(ctx, store, move |data| {
        let mut items = strings(&data[&key]);
        items.retain(|item| item != &value);
        match operation.as_str() {
            "add" => items.insert(0, value),
            "clear" => items.clear(),
            _ => {}
        }
        items.truncate(limit);
        data[&key] = json!(items);
        Ok(())
    })
    .await
}
