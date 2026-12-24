mod ray;
pub mod ruler;
mod svgl;
mod tailwind;
mod web;

use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

const RUN: &str = "extension:run-command";
const SEARCH: &str = "extension:search-text-changed";
const ACTION: &str = "extension:invoke-action";

#[derive(Clone, Copy)]
pub enum Port {
    Ray,
    Svgl,
    Tailwind,
    Ruler,
}

impl Extension for Port {
    fn id(&self) -> &'static str {
        match self {
            Self::Ray => "com.tezbar.native.ray-so",
            Self::Svgl => "com.tezbar.native.svgl",
            Self::Tailwind => "com.tezbar.native.tailwindcss",
            Self::Ruler => "com.tezbar.native.ruler",
        }
    }

    fn version(&self) -> &'static str {
        "0.1.0"
    }

    fn commands(&self) -> &'static [&'static str] {
        match self {
            Self::Ray => &["create-a-snippet", "generate-image"],
            Self::Svgl => &["index", "request", "setup-shadcn-registry"],
            Self::Tailwind => &[
                "search-documentation",
                "search-classes",
                "search-colors",
                "search-components",
            ],
            Self::Ruler => &["ruler"],
        }
    }

    fn concurrency(&self, _command: &str) -> sdk::CommandConcurrency {
        match self {
            Self::Ruler => sdk::CommandConcurrency::RejectWhileBusy,
            _ => sdk::CommandConcurrency::Serialize,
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
            let route = match operation {
                RUN => {
                    *state = json!({"prefs":payload["preferences"],"query":""});
                    Value::Null
                }
                SEARCH => {
                    if text(payload, "searchText").len() > 4096 {
                        return Err("Search text is too long".into());
                    }
                    state["query"] = payload["searchText"].clone();
                    Value::Null
                }
                ACTION => state["routes"]
                    .get(text(payload, "actionId"))
                    .ok_or("Action is no longer available")?
                    .clone(),
                _ => return Ok(sdk::unchanged()),
            };
            let call = Call {
                ctx,
                operation,
                command,
                payload,
                state,
                route,
            };
            match self {
                Self::Ray => ray::handle(call).await,
                Self::Svgl => svgl::handle(call).await,
                Self::Tailwind => tailwind::handle(call).await,
                Self::Ruler => ruler::handle(call).await,
            }
        })
    }
}

struct Call<'a> {
    ctx: &'a ExtensionContext,
    operation: &'a str,
    command: &'a str,
    payload: &'a Value,
    state: &'a mut Value,
    route: Value,
}

impl Call<'_> {
    fn op(&self) -> &str {
        text(&self.route, "op")
    }

    fn value(&self) -> &Value {
        &self.route["value"]
    }

    fn values(&self) -> &Value {
        &self.payload["formValues"]
    }
}

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

fn pref<'a>(v: &'a Value, key: &str, default: &'a str) -> &'a str {
    v[key].as_str().filter(|s| !s.is_empty()).unwrap_or(default)
}

fn check(reply: Value) -> Result<(), String> {
    if reply == false || reply["ok"] == false || reply["success"] == false {
        return Err("Tezbar could not complete the requested action".into());
    }
    Ok(())
}

async fn effect(ctx: &ExtensionContext, op: &str, value: &str) -> CoreResult {
    check(match op {
        "open" => sdk::open(ctx, value).await?,
        "copy" => sdk::copy(ctx, value).await?,
        _ => return Err("Unknown host action".into()),
    })?;
    Ok(sdk::unchanged())
}

fn hud(mut result: Value, title: impl AsRef<str>) -> Value {
    result["effects"] = json!([{"kind":"hud","title":title.as_ref()}]);
    result
}

fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type":kind,"props":props,"children":children})
}

fn item(kind: &str, id: &str, title: &str, subtitle: &str, ids: Vec<String>) -> Value {
    node(
        kind,
        json!({"id":id,"title":title,"subtitle":subtitle,"actionIds":ids}),
        vec![],
    )
}

fn field(kind: &str, id: &str, title: &str, placeholder: &str, required: bool) -> Value {
    node(
        kind,
        json!({"id":id,"title":title,"placeholder":placeholder,"required":required}),
        vec![],
    )
}

fn option(kind: &str, value: &str, title: &str) -> Value {
    node(kind, json!({"value":value,"title":title}), vec![])
}

fn search_props(query: &str, placeholder: &str) -> Value {
    json!({"searchText":query,"searchBarPlaceholder":placeholder,"filtering":false,"__hasServerSearch":true})
}

fn matches(query: &str, haystack: &str) -> bool {
    let haystack = haystack.to_lowercase();
    query
        .to_lowercase()
        .split_whitespace()
        .all(|token| haystack.contains(token))
}

#[derive(Default)]
struct View {
    routes: Map<String, Value>,
    actions: Vec<Value>,
}

impl View {
    fn callback(&mut self, op: &str, value: Value) -> String {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = format!("action-{}", NEXT.fetch_add(1, Ordering::Relaxed));
        self.routes
            .insert(id.clone(), json!({"op":op,"value":value}));
        id
    }

    fn action(&mut self, title: &str, op: &str, value: impl Into<Value>) -> String {
        self.action_kind(title, op, value.into(), "Action")
    }

    fn action_kind(&mut self, title: &str, op: &str, value: Value, kind: &str) -> String {
        let id = self.callback(op, value);
        self.actions
            .push(json!({"id":id,"title":title,"kind":kind}));
        id
    }

    fn finish(self, state: &mut Value, title: &str, root: Value) -> Value {
        state["routes"] = Value::Object(self.routes);
        sdk::view(title, root, self.actions)
    }
}
