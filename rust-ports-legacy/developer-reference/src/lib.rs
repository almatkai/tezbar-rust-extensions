mod caniuse;
mod hacker_news;
mod npm;
mod vim;
mod web;

use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use url::Url;

const RUN: &str = "extension:run-command";
const SEARCH: &str = "extension:search-text-changed";
const ACTION: &str = "extension:invoke-action";

pub enum Port {
    Npm,
    Vim,
    CanIUse,
    HackerNews,
}

impl Extension for Port {
    fn id(&self) -> &'static str {
        match self {
            Self::Npm => "com.tezbar.native.search-npm",
            Self::Vim => "com.tezbar.native.vim-bro",
            Self::CanIUse => "com.tezbar.native.can-i-use",
            Self::HackerNews => "com.tezbar.native.hacker-news",
        }
    }

    fn version(&self) -> &'static str {
        "0.1.0"
    }

    fn commands(&self) -> &'static [&'static str] {
        match self {
            Self::Npm => &["index", "favorites"],
            Self::Vim | Self::CanIUse => &["index"],
            Self::HackerNews => &["frontpage"],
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
            let mut next = state.clone();
            match operation {
                RUN => next = json!({"query":"","page":0,"preferences":payload["preferences"]}),
                SEARCH => {
                    let query = text(payload, "searchText");
                    if query.len() > 4096 {
                        return Err("Search text is too long".into());
                    }
                    next["query"] = json!(query);
                    next["page"] = json!(0);
                }
                ACTION => {
                    let route = state["actions"]
                        .get(text(payload, "actionId"))
                        .and_then(Value::as_array)
                        .ok_or("Action is no longer available")?;
                    let kind = route[0].as_str().unwrap_or_default();
                    let data = &route[1];
                    match kind {
                        "open" | "copy" => {
                            return effect(ctx, kind, data.as_str().unwrap_or_default()).await
                        }
                        _ => {
                            let result = self
                                .render(ctx, command, &mut next, kind, data, payload)
                                .await?;
                            *state = next;
                            return Ok(result);
                        }
                    }
                }
                "extension:refresh-session" | "extension:dispose-session" => {
                    return Ok(sdk::unchanged())
                }
                _ => return Err("Unsupported operation".into()),
            }
            let result = self
                .render(ctx, command, &mut next, operation, &Value::Null, payload)
                .await?;
            *state = next;
            Ok(result)
        })
    }
}

impl Port {
    async fn render(
        &self,
        ctx: &ExtensionContext,
        command: &str,
        state: &mut Value,
        action: &str,
        data: &Value,
        payload: &Value,
    ) -> CoreResult {
        match self {
            Self::Npm => npm::handle(ctx, command, state, action, data).await,
            Self::Vim => vim::handle(ctx, state, action, data, dropdown_value(payload)).await,
            Self::CanIUse => caniuse::handle(state, action, data),
            Self::HackerNews => {
                hacker_news::handle(ctx, state, action, dropdown_value(payload)).await
            }
        }
    }
}

pub async fn run(port: Port) -> Result<(), String> {
    tezbar_visible_replies::serve(port).await
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn values(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn dropdown_value(payload: &Value) -> &str {
    text(&payload["formValues"], "value")
}

fn page(state: &Value) -> usize {
    state["page"].as_u64().unwrap_or(0) as usize
}

fn matches_query(haystack: &str, query: &str) -> bool {
    let haystack = haystack.to_lowercase();
    query
        .split_whitespace()
        .all(|word| haystack.contains(&word.to_lowercase()))
}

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

fn section(title: &str, rows: Vec<Value>) -> Value {
    node("List.Section", json!({"title":title}), rows)
}

#[derive(Default)]
struct View {
    actions: Vec<Value>,
    routes: Map<String, Value>,
}

impl View {
    fn action(&mut self, title: &str, operation: &str, data: impl Into<Value>) -> String {
        let id = self.route(operation, data);
        let kind = match operation {
            "open" => "Action.OpenInBrowser",
            "copy" => "Action.CopyToClipboard",
            _ => "Action",
        };
        self.actions
            .push(json!({"id":id,"title":title,"kind":kind}));
        id
    }

    fn route(&mut self, operation: &str, data: impl Into<Value>) -> String {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = format!("a{}", NEXT.fetch_add(1, Ordering::Relaxed));
        self.routes
            .insert(id.clone(), json!([operation, data.into()]));
        id
    }

    fn dropdown(&mut self, title: &str, value: &str, choices: &[(&str, &str)]) -> Value {
        node(
            "List.Dropdown",
            json!({"tooltip":title,"value":value,"actionId":self.route("dropdown", Value::Null)}),
            choices
                .iter()
                .map(|&(id, label)| {
                    node(
                        "List.Dropdown.Item",
                        json!({"value":id,"title":label}),
                        vec![],
                    )
                })
                .collect(),
        )
    }

    fn list(
        self,
        state: &mut Value,
        title: &str,
        placeholder: &str,
        mut props: Value,
        rows: Vec<Value>,
    ) -> Value {
        props["searchBarPlaceholder"] = json!(placeholder);
        props["searchText"] = state["query"].clone();
        props["filtering"] = json!(false);
        props["__hasServerSearch"] = json!(true);
        self.finish(state, title, node("List", props, rows))
    }

    fn finish(self, state: &mut Value, title: &str, root: Value) -> Value {
        state["actions"] = Value::Object(self.routes);
        sdk::view(title, root, self.actions)
    }
}

fn web_link(target: &str) -> Option<Url> {
    let url = Url::parse(target).ok()?;
    (matches!(url.scheme(), "http" | "https")
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(url)
}

async fn effect(ctx: &ExtensionContext, kind: &str, target: &str) -> CoreResult {
    let reply = if kind == "open" {
        let url = web_link(target).ok_or("Invalid web link")?;
        sdk::open(ctx, url.as_str()).await?
    } else {
        sdk::copy(ctx, target).await?
    };
    if reply == false || reply["ok"] == false || reply["success"] == false {
        return Err("Tezbar could not complete the requested action".into());
    }
    Ok(sdk::unchanged())
}

fn update_items(
    store: &mut Value,
    key: &str,
    item: &Value,
    id_key: &str,
    operation: &str,
    limit: usize,
) {
    let mut items = store[key].as_array().cloned().unwrap_or_default();
    if operation == "clear" {
        items.clear();
    } else {
        items.retain(|candidate| candidate[id_key] != item[id_key]);
        if operation == "add" {
            items.insert(0, item.clone());
        }
    }
    items.truncate(limit);
    store[key] = json!(items);
}
