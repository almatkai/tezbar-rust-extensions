mod bookmarks;
mod images;
mod toothpick;

use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

const RUN: &str = "extension:run-command";
const SEARCH: &str = "extension:search-text-changed";
const ACTION: &str = "extension:invoke-action";
const REFRESH: &str = "extension:refresh-session";

pub enum Port {
    Images,
    Toothpick,
    Bookmarks,
}

impl Extension for Port {
    fn id(&self) -> &'static str {
        match self {
            Self::Images => "com.tezbar.native.sips",
            Self::Toothpick => "com.tezbar.native.toothpick",
            Self::Bookmarks => "com.tezbar.native.browser-bookmarks",
        }
    }

    fn version(&self) -> &'static str {
        "0.1.0"
    }

    fn commands(&self) -> &'static [&'static str] {
        match self {
            Self::Images => images::COMMANDS,
            Self::Toothpick => toothpick::COMMANDS,
            Self::Bookmarks => &["index"],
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
            match operation {
                RUN => *state = json!({"prefs":payload["preferences"], "query":""}),
                SEARCH => {
                    let query = text(payload, "searchText");
                    if query.len() > 4096 {
                        return Err("Search text is too long".into());
                    }
                    state["query"] = json!(query);
                }
                ACTION | REFRESH => {}
                "extension:dispose-session" => return Ok(sdk::unchanged()),
                _ => return Err("Unsupported operation".into()),
            }
            let route = if operation == ACTION {
                state["routes"]
                    .get(text(payload, "actionId"))
                    .cloned()
                    .ok_or("This action is no longer available")?
            } else {
                Value::Null
            };
            match self {
                Self::Images => {
                    images::handle(ctx, command, operation, payload, state, route).await
                }
                Self::Toothpick => {
                    toothpick::handle(ctx, command, operation, payload, state, route).await
                }
                Self::Bookmarks => bookmarks::handle(ctx, operation, state, route).await,
            }
        })
    }
}

pub async fn run(port: Port) -> Result<(), String> {
    tezbar_visible_replies::serve(port).await
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type":kind, "props":props, "children":children})
}

fn row(id: impl ToString, title: &str, subtitle: &str, actions: Vec<String>) -> Value {
    node(
        "List.Item",
        json!({"id":id.to_string(), "title":title, "subtitle":subtitle,
                            "actionIds":actions}),
        vec![],
    )
}

fn empty(title: &str, description: &str) -> Value {
    node(
        "List.EmptyView",
        json!({"title":title, "description":description}),
        vec![],
    )
}

#[derive(Default)]
struct List {
    actions: Vec<Value>,
    routes: serde_json::Map<String, Value>,
}

impl List {
    fn action(&mut self, title: &str, kind: &str, route: Value) -> String {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = format!("a{}", NEXT.fetch_add(1, Ordering::Relaxed));
        self.routes.insert(id.clone(), route);
        self.actions
            .push(json!({"id":id, "title":title, "kind":kind}));
        id
    }

    fn finish(self, state: &mut Value, title: &str, children: Vec<Value>) -> Value {
        state["routes"] = Value::Object(self.routes);
        let props =
            json!({"searchText":state["query"], "filtering":false, "__hasServerSearch":true});
        sdk::view(title, node("List", props, children), self.actions)
    }
}

fn toast(mut reply: Value, result: Result<String, String>) -> Value {
    let effect = match result {
        Ok(title) => json!({"kind":"toast", "style":"success", "title":title}),
        Err(message) => {
            json!({"kind":"toast", "style":"failure", "title":"Command failed", "message":message})
        }
    };
    reply["effects"] = json!([effect]);
    reply
}

async fn effect(ctx: &ExtensionContext, method: &str, params: Value) -> CoreResult {
    let reply = ctx.host(method, params).await?;
    if reply == false || reply["ok"] == false || reply["success"] == false {
        return Err("Tezbar could not complete the requested action".into());
    }
    Ok(reply)
}
