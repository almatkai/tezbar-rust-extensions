mod claude;
mod git;

use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

#[derive(Clone, Copy)]
pub enum Catalog {
    Git,
    Claude,
}

impl Catalog {
    fn command(&self) -> &'static str {
        self.commands()[0]
    }
}

impl Extension for Catalog {
    fn id(&self) -> &'static str {
        match self {
            Self::Git => "com.tezbar.native.git-commands",
            Self::Claude => "com.tezbar.native.claude-code-cheatsheet",
        }
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        match self {
            Self::Git => &["search-commands"],
            Self::Claude => &["index"],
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
            if command != self.command() {
                return Err("Unknown reference command".into());
            }
            let mut route = Value::Null;
            match operation {
                "extension:run-command" => {
                    *state = json!({"query":"","preferences":payload["preferences"]});
                }
                "extension:search-text-changed" => {
                    let query = payload["searchText"].as_str().unwrap_or("");
                    state["query"] = json!(query.chars().take(256).collect::<String>());
                }
                "extension:invoke-action" => {
                    let action = payload["actionId"].as_str().unwrap_or("");
                    route = state["routes"]
                        .get(action)
                        .cloned()
                        .ok_or("Action is no longer available")?;
                }
                "extension:refresh-session" => {}
                _ => return Ok(sdk::unchanged()),
            }
            if payload["preferences"].is_object() {
                state["preferences"] = payload["preferences"].clone();
            }
            match self {
                Self::Git => git::handle(ctx, state, &route).await,
                Self::Claude => claude::handle(ctx, state, &route, payload).await,
            }
        })
    }
}

pub async fn run(catalog: Catalog) -> Result<(), String> {
    tezbar_visible_replies::serve(catalog).await
}

#[derive(Default)]
struct View {
    actions: Vec<Value>,
    routes: Map<String, Value>,
}

impl View {
    fn register(&mut self, verb: &str, value: impl Into<Value>) -> String {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = format!("ref-{}", NEXT.fetch_add(1, Ordering::Relaxed));
        self.routes
            .insert(id.clone(), json!({"verb":verb,"value":value.into()}));
        id
    }

    fn action(&mut self, title: &str, kind: &str, verb: &str, value: impl Into<Value>) -> String {
        let id = self.register(verb, value);
        self.actions
            .push(json!({"id":id,"title":title,"kind":kind}));
        id
    }

    fn shortcut_action(
        &mut self,
        title: &str,
        kind: &str,
        verb: &str,
        value: &str,
        modifiers: &[&str],
        key: &str,
    ) -> String {
        let id = self.action(title, kind, verb, value);
        self.actions.last_mut().unwrap()["shortcut"] = json!({"modifiers":modifiers,"key":key});
        id
    }

    fn finish(self, title: &str, root: Value, state: &mut Value) -> Value {
        state["routes"] = Value::Object(self.routes);
        sdk::view(title, root, self.actions)
    }
}

fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type":kind,"props":props,"children":children})
}

fn section(title: &str, rows: Vec<Value>) -> Value {
    node("List.Section", json!({"title":title}), rows)
}

async fn transfer(ctx: &ExtensionContext, text: &str, paste: bool) -> Result<(), String> {
    let method = if paste {
        "host.clipboard.pasteText"
    } else {
        "host.clipboard.write"
    };
    let reply = ctx.host(method, json!({"text":text})).await?;
    if reply == false || reply["ok"] == false || reply["success"] == false {
        return Err("Tezbar could not complete the clipboard action".into());
    }
    Ok(())
}
