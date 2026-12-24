mod music;
mod search;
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Port {
    Kagi,
    YouTube,
    Music,
}

impl Extension for Port {
    fn id(&self) -> &'static str {
        match self {
            Self::Kagi => "com.tezbar.native.kagi-search",
            Self::YouTube => "com.tezbar.native.youtube-search",
            Self::Music => "com.tezbar.native.idonthavespotify",
        }
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        match self {
            Self::Kagi => &["index"],
            Self::YouTube => &["index", "searchSelectText"],
            Self::Music => &[
                "search",
                "toSpotify",
                "toYouTube",
                "toAppleMusic",
                "toDeezer",
                "toSoundCloud",
                "toTidal",
                "toQobuz",
                "toBandcamp",
                "toPandora",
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
                SEARCH | ACTION | REFRESH => {}
                "extension:dispose-session" => return Ok(sdk::unchanged()),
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
            if *self == Self::Music {
                music::handle(ctx, command, operation, payload, state, &route).await
            } else {
                search::handle(*self, ctx, command, operation, payload, state, &route).await
            }
        })
    }
}

pub async fn run(port: Port) -> Result<(), String> {
    tezbar_visible_replies::serve(port).await
}

fn text<'a>(obj: &'a Value, key: &str) -> &'a str {
    obj[key].as_str().unwrap_or_default()
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn valid_query(query: &str) -> bool {
    !query.trim().is_empty() && query.len() <= MAX_QUERY && !query.contains('\0')
}

fn clipped(value: &str, max_chars: usize) -> String {
    value.chars().take(max_chars).collect()
}

fn query_url(base: &str, key: &str, value: &str) -> Url {
    let mut url = Url::parse(base).expect("valid pinned URL");
    url.query_pairs_mut().append_pair(key, value);
    url
}

async fn open(ctx: &ExtensionContext, target: &str) -> CoreResult {
    let url = web::url(target).ok_or("Only valid HTTP and HTTPS addresses can be opened")?;
    let reply = sdk::open(ctx, url.as_str()).await?;
    if reply != true && reply["ok"] != true && reply["success"] != true {
        return Err("Tezbar could not open the browser".into());
    }
    Ok(sdk::unchanged())
}

async fn open_and_close(ctx: &ExtensionContext, target: &str) -> CoreResult {
    let reply = open(ctx, target).await?;
    let _ = ctx
        .host("host.window.visibility", json!({"visible":false}))
        .await;
    Ok(reply)
}

async fn copy(ctx: &ExtensionContext, value: &str) -> CoreResult {
    let reply = sdk::copy(ctx, value).await?;
    if reply == false || reply["ok"] == false || reply["success"] == false {
        return Err("Tezbar could not copy the text".into());
    }
    Ok(sdk::unchanged())
}

async fn confirm_clear(ctx: &ExtensionContext) -> Result<bool, String> {
    let reply = ctx
        .host(
            "host.dialog.confirm",
            json!({
                "title": "Clear search history?",
                "message": "This removes the saved searches in this extension.",
                "buttons": ["Cancel", "Delete"],
                "cancelId": 0, "defaultId": 0,
                "primaryAction": {"title": "Delete", "style": "destructive"}
            }),
        )
        .await?;
    Ok(reply["response"] == 1 || reply == true || reply["confirmed"] == true)
}

async fn read_text(ctx: &ExtensionContext, method: &str, params: Value) -> Option<String> {
    let reply = ctx.host(method, params).await.ok()?;
    let value = reply.as_str().or_else(|| reply["text"].as_str())?.trim();
    (!value.is_empty() && value.len() <= MAX_URL && !value.contains('\0')).then(|| value.to_owned())
}

async fn clipboard(ctx: &ExtensionContext) -> Option<String> {
    read_text(ctx, "host.clipboard.read", json!({"format":"text"})).await
}

async fn settings(ctx: &ExtensionContext) -> CoreResult {
    ctx.host("host.settings.open", json!({"section":"extensions"}))
        .await?;
    Ok(sdk::unchanged())
}

fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type":kind,"props":props,"children":children})
}

fn list_props(placeholder: &str, query: &str) -> Value {
    json!({"searchBarPlaceholder":placeholder,"searchText":query,"filtering":false,"__hasServerSearch":true})
}

fn row(id: &str, title: &str, subtitle: &str, actions: Vec<String>) -> Value {
    json!({"type":"List.Item","props":{"id":id,"title":title,"subtitle":subtitle,"actionIds":actions}})
}

#[derive(Default)]
struct View {
    actions: Vec<Value>,
    routes: Map<String, Value>,
}

impl View {
    fn action(&mut self, title: &str, operation: &str, value: &str) -> String {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = format!("a{}", NEXT.fetch_add(1, Ordering::Relaxed));
        self.routes
            .insert(id.clone(), json!({"operation":operation,"value":value}));
        self.actions
            .push(json!({"id":id,"title":title,"kind":"Action"}));
        id
    }

    fn finish(self, state: &mut Value, title: &str, root: Value) -> Value {
        state["routes"] = Value::Object(self.routes);
        sdk::view(title, root, self.actions)
    }
}
