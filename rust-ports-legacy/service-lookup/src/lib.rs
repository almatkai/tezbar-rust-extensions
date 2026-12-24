mod imdb;
mod mail;
mod reddit;
mod vercel;
mod web;

use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use url::Url;

const RUN: &str = "extension:run-command";
const SEARCH: &str = "extension:search-text-changed";
const ACTION: &str = "extension:invoke-action";
const REFRESH: &str = "extension:refresh-session";

pub enum Port {
    Imdb,
    Reddit,
    Mail,
    Vercel,
}

impl Extension for Port {
    fn id(&self) -> &'static str {
        match self {
            Self::Imdb => "com.tezbar.native.imdb",
            Self::Reddit => "com.tezbar.native.reddit-search",
            Self::Mail => "com.tezbar.native.temporary-email",
            Self::Vercel => "com.tezbar.native.vercast",
        }
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        match self {
            Self::Imdb => &["combined", "movies", "series", "games"],
            Self::Reddit => &["index", "search-subreddits", "quick-search-subreddit"],
            Self::Mail => &["index"],
            Self::Vercel => vercel::COMMANDS,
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
            if operation == "extension:dispose-session" {
                return Ok(sdk::unchanged());
            }
            if !matches!(operation, RUN | SEARCH | ACTION | REFRESH) {
                return Err("Unsupported operation".into());
            }
            if operation == RUN {
                *state = json!({});
            }
            if operation == SEARCH && text(payload, "searchText").len() > 512 {
                return Err("Search text must be at most 512 bytes".into());
            }
            let route = if operation == ACTION {
                let id = text(payload, "actionId");
                state["actions"]
                    .get(id)
                    .cloned()
                    .ok_or("Action is no longer available")?
            } else {
                Value::Null
            };
            let verb = text(&route, "verb");
            let value = &route["value"];
            if matches!(verb, "open" | "copy") {
                return effect(ctx, verb, value.as_str().ok_or("Invalid action value")?).await;
            }
            match self {
                Self::Imdb => imdb::handle(command, operation, payload, state, verb, value).await,
                Self::Reddit => {
                    reddit::handle(ctx, command, operation, payload, state, verb, value).await
                }
                Self::Mail => mail::handle(ctx, operation, payload).await,
                Self::Vercel => {
                    vercel::handle(ctx, command, operation, payload, state, verb, value).await
                }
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

fn pref<'a>(payload: &'a Value, key: &str) -> &'a str {
    text(&payload["preferences"], key).trim()
}

fn array<'a>(value: &'a Value, error: &str) -> Result<&'a [Value], String> {
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| error.to_owned())
}

fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type":kind,"props":props,"children":children})
}

fn row(id: &str, title: &str, subtitle: &str, actions: &[String]) -> Value {
    node(
        "List.Item",
        json!({"id":id,"title":title,"subtitle":subtitle,"actionIds":actions}),
        vec![],
    )
}

fn list_props(placeholder: &str, query: &str, server_search: bool) -> Value {
    json!({"searchBarPlaceholder":placeholder,"searchText":query,"filtering":!server_search,
           "__hasServerSearch":server_search,"throttle":server_search})
}

fn list(props: Value, mut rows: Vec<Value>, empty_message: &str) -> Value {
    if rows.is_empty() {
        rows.push(node(
            "List.EmptyView",
            json!({"title":empty_message}),
            vec![],
        ));
    }
    node("List", props, rows)
}

#[derive(Default)]
struct View {
    actions: Vec<Value>,
    routes: Map<String, Value>,
}

impl View {
    fn bind(&mut self, verb: &str, value: Value) -> String {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = format!("action-{}", NEXT.fetch_add(1, Ordering::Relaxed));
        self.routes
            .insert(id.clone(), json!({"verb":verb,"value":value}));
        id
    }

    fn action(&mut self, title: &str, verb: &str, value: Value) -> String {
        self.action_kind(title, verb, value, "Action")
    }

    fn action_kind(&mut self, title: &str, verb: &str, value: Value, kind: &str) -> String {
        let id = self.bind(verb, value);
        self.actions
            .push(json!({"id":id,"title":title,"kind":kind}));
        id
    }

    fn links(&mut self, target: &str) -> Vec<String> {
        vec![
            self.action("Open in Browser", "open", json!(target)),
            self.action("Copy URL", "copy", json!(target)),
        ]
    }

    fn finish(self, state: &mut Value, title: &str, root: Value) -> Value {
        state["actions"] = Value::Object(self.routes);
        sdk::view(title, root, self.actions)
    }
}

fn dropdown(id: &str, label: &str, selected: &str, options: &[(&str, &str)]) -> Value {
    node(
        "List.Dropdown",
        json!({"actionId":id,"tooltip":label,"value":selected}),
        options
            .iter()
            .map(|(value, title)| {
                node(
                    "List.Dropdown.Item",
                    json!({"value":value,"title":title}),
                    vec![],
                )
            })
            .collect(),
    )
}

fn markdown_text(text: &str) -> String {
    text.chars()
        .filter(|ch| !ch.is_control() || matches!(ch, '\r' | '\n' | '\t'))
        .flat_map(|ch| {
            let escape = r#"\`*_{}[]<>()#+-.!|~"#.contains(ch);
            escape
                .then_some('\\')
                .into_iter()
                .chain(std::iter::once(ch))
        })
        .collect()
}

async fn effect(ctx: &ExtensionContext, verb: &str, value: &str) -> CoreResult {
    let result = if verb == "open" {
        let url = Url::parse(value).map_err(|_| "Invalid browser URL")?;
        if url.scheme() != "https"
            || url.host().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err("Invalid browser URL".into());
        }
        sdk::open(ctx, value).await?
    } else {
        sdk::copy(ctx, value).await?
    };
    if result == false || result["ok"] == false || result["success"] == false {
        return Err("Tezbar could not complete the requested action".into());
    }
    Ok(sdk::unchanged())
}
