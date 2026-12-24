mod browser;
mod duck;
mod sites;
mod urban;
mod web;

use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use url::Url;

const RUN: &str = "extension:run-command";
const SEARCH: &str = "extension:search-text-changed";
const ACTION: &str = "extension:invoke-action";
const REFRESH: &str = "extension:refresh-session";
const MAX_QUERY: usize = 1024;
const MAX_URL: usize = 8192;

pub enum Port {
    Duck,
    Urban,
    Sites,
    Browser,
}

#[derive(Default)]
struct Runtime {
    tray: browser::Tray,
}

struct NativePort(Port, Runtime);

impl Extension for NativePort {
    fn id(&self) -> &'static str {
        match self.0 {
            Port::Duck => "com.tezbar.native.duck-duck-go-search",
            Port::Urban => "com.tezbar.native.urban-dictionary",
            Port::Sites => "com.tezbar.native.any-website-search",
            Port::Browser => "com.tezbar.native.open-link-in-specific-browser",
        }
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        match self.0 {
            Port::Duck | Port::Urban => &["index"],
            Port::Sites => &["search-any-site"],
            Port::Browser => &[
                "open-link-in-specific-browser",
                "open-link-from-menubar",
                "open-selected-link",
            ],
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
                RUN => *state = json!({"query": ""}),
                SEARCH => {
                    let query = text(payload, "searchText");
                    validate_query(query)?;
                    // Each view owns its search field, including nested lists.
                }
                ACTION => {}
                REFRESH | "extension:dispose-session" => return Ok(sdk::unchanged()),
                _ => return Err("Unsupported operation".into()),
            }
            let route = if operation == ACTION {
                state["routes"]
                    .get(text(payload, "actionId"))
                    .cloned()
                    .ok_or("Action is no longer available")?
            } else {
                Value::Null
            };
            match self.0 {
                Port::Duck => duck::handle(ctx, operation, payload, state, &route).await,
                Port::Urban => urban::handle(ctx, operation, payload, state, &route).await,
                Port::Sites => sites::handle(ctx, operation, payload, state, &route).await,
                Port::Browser => {
                    self.1
                        .tray
                        .handle(ctx, command, operation, payload, state, &route)
                        .await
                }
            }
        })
    }

    fn background_activate<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        params: &'a Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if matches!(self.0, Port::Browser) {
                return self.1.tray.activate(ctx, params).await;
            }
            Err("Background activation unsupported".into())
        })
    }

    fn background_event<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        params: &'a Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if matches!(self.0, Port::Browser) {
                return self.1.tray.event(ctx, params).await;
            }
            Err("Background event unsupported".into())
        })
    }
}

pub async fn run(port: Port) -> Result<(), String> {
    tezbar_visible_replies::serve(NativePort(port, Runtime::default())).await
}

fn text<'a>(obj: &'a Value, key: &str) -> &'a str {
    obj[key].as_str().unwrap_or_default()
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn validate_query(query: &str) -> Result<(), String> {
    if query.len() > MAX_QUERY || query.contains('\0') {
        return Err("Search text must be at most 1024 bytes and contain no NUL".into());
    }
    Ok(())
}

fn clipped(value: &str, max_chars: usize) -> String {
    value.chars().take(max_chars).collect()
}

fn acknowledged(value: &Value) -> bool {
    value == true || value["ok"] == true || value["success"] == true
}

async fn open(ctx: &ExtensionContext, target: &str) -> CoreResult {
    let url = web::url(target).ok_or("Only valid HTTP and HTTPS addresses can be opened")?;
    if !acknowledged(&sdk::open(ctx, url.as_str()).await?) {
        return Err("Tezbar could not open the browser".into());
    }
    Ok(sdk::unchanged())
}

async fn copy(ctx: &ExtensionContext, value: &str) -> CoreResult {
    let reply = sdk::copy(ctx, value).await?;
    if reply == false || reply["ok"] == false || reply["success"] == false {
        return Err("Tezbar could not copy the text".into());
    }
    Ok(sdk::unchanged())
}

async fn confirm(ctx: &ExtensionContext, title: &str, action: &str) -> Result<bool, String> {
    let reply = ctx
        .host(
            "host.dialog.confirm",
            json!({
                "title": title,
                "message": title,
                "buttons": ["Cancel", action],
                "cancelId": 0,
                "defaultId": 0,
                "primaryAction": {"title": action, "style": "destructive"},
            }),
        )
        .await?;
    Ok(reply["response"] == 1 || reply == true || reply["confirmed"] == true)
}

async fn read_text(ctx: &ExtensionContext, method: &str, params: Value) -> Option<String> {
    let reply = ctx.host(method, params).await.ok()?;
    let text = reply.as_str().or_else(|| reply["text"].as_str())?.trim();
    if text.is_empty() || text.len() > MAX_URL || text.contains('\0') {
        return None;
    }
    Some(text.to_owned())
}

async fn clipboard(ctx: &ExtensionContext) -> Option<String> {
    read_text(ctx, "host.clipboard.read", json!({"format":"text"})).await
}

fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type":kind,"props":props,"children":children})
}

fn list_props(placeholder: &str, query: &str) -> Value {
    json!({"searchBarPlaceholder":placeholder,"searchText":query,"filtering":false,"__hasServerSearch":true})
}

fn row(kind: &str, id: &str, title: &str, subtitle: &str, actions: Vec<String>) -> Value {
    json!({"type":format!("{kind}.Item"),"props":{"id":id,"title":title,"subtitle":subtitle,"actionIds":actions}})
}

fn empty(kind: &str, title: &str) -> Value {
    json!({"type":format!("{kind}.EmptyView"),"props":{"title":title}})
}

fn next_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    format!("a{}", NEXT.fetch_add(1, Ordering::Relaxed))
}

#[derive(Default)]
struct View {
    actions: Vec<Value>,
    routes: Map<String, Value>,
}

impl View {
    fn callback(&mut self, operation: &str, value: &str) -> String {
        let id = next_id();
        self.routes
            .insert(id.clone(), json!({"operation":operation,"value":value}));
        id
    }

    fn action(&mut self, title: &str, operation: &str, value: &str) -> String {
        let id = self.callback(operation, value);
        self.actions
            .push(json!({"id":id,"title":title,"kind":"Action"}));
        id
    }

    fn finish(self, state: &mut Value, title: &str, root: Value) -> Value {
        state["routes"] = Value::Object(self.routes);
        sdk::view(title, root, self.actions)
    }
}
