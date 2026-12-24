use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use url::Url;

pub fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

pub fn truncate(value: &str, limit: usize) -> &str {
    &value[..value.floor_char_boundary(limit.min(value.len()))]
}

pub fn safe_url(raw: &str) -> Option<Url> {
    if raw.len() > 1024 || raw.chars().any(char::is_control) {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    (url.scheme() == "https"
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none())
    .then_some(url)
}

pub fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type":kind,"props":props,"children":children})
}

pub fn section(title: &str, rows: Vec<Value>) -> Value {
    node("List.Section", json!({"title":title}), rows)
}

pub fn empty(title: &str, description: &str) -> Value {
    node(
        "List.EmptyView",
        json!({"title":title,"description":description}),
        vec![],
    )
}

pub fn row(id: &str, title: &str, subtitle: &str, actions: Vec<String>) -> Value {
    node(
        "List.Item",
        json!({"id":id,"title":title,"subtitle":subtitle,"actionIds":actions}),
        vec![],
    )
}

pub fn search_props(placeholder: &str, query: &Value) -> Value {
    json!({"__hasServerSearch":true,"filtering":false,"searchText":query,
           "searchBarPlaceholder":placeholder})
}

pub fn toast(reply: &mut Value, style: &str, title: &str, message: &str) {
    reply["effects"] = json!([{"kind":"toast","style":style,"title":title,"message":message}]);
}

pub fn limit(state: &mut Value, operation: &str, page: usize, max: usize) -> usize {
    let old = state["limit"].as_u64().unwrap_or(page as u64) as usize;
    let current = if operation == crate::MORE {
        (old + page).min(max)
    } else {
        old
    };
    state["limit"] = json!(current);
    current
}

#[derive(Default)]
pub struct View {
    actions: Vec<Value>,
    routes: Map<String, Value>,
}

impl View {
    fn callback(&mut self, verb: &str, data: impl Into<Value>) -> String {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = format!("docs-{}", NEXT.fetch_add(1, Ordering::Relaxed));
        self.routes
            .insert(id.clone(), json!({"verb":verb,"data":data.into()}));
        id
    }

    pub fn action(&mut self, title: &str, verb: &str, data: impl Into<Value>) -> String {
        self.action_kind("Action", title, verb, data)
    }

    pub fn action_kind(
        &mut self,
        kind: &str,
        title: &str,
        verb: &str,
        data: impl Into<Value>,
    ) -> String {
        let id = self.callback(verb, data);
        self.actions
            .push(json!({"kind":kind,"id":id,"title":title}));
        id
    }

    pub fn dropdown<'a>(
        &mut self,
        title: &str,
        selected: &str,
        options: impl Iterator<Item = (&'a str, &'a str)>,
    ) -> Value {
        node(
            "List.Dropdown",
            json!({"tooltip":title,"value":selected,"actionId":self.callback("select", Value::Null)}),
            options
                .map(|(id, title)| {
                    node(
                        "List.Dropdown.Item",
                        json!({"value":id,"title":title}),
                        vec![],
                    )
                })
                .collect(),
        )
    }

    pub fn link_actions(&mut self, url: &str) -> Vec<String> {
        vec![
            self.action("Open in Browser", "open", url),
            self.action("Copy URL", "copy", url),
        ]
    }

    pub fn finish(self, state: &mut Value, title: &str, root: Value) -> Value {
        state["routes"] = Value::Object(self.routes);
        sdk::view(title, root, self.actions)
    }
}

pub fn checked(reply: Value, error: &str) -> CoreResult {
    if reply == false || reply["ok"] == false || reply["success"] == false {
        return Err(error.into());
    }
    Ok(reply)
}

pub async fn link_effect(ctx: &ExtensionContext, verb: &str, value: &Value) -> CoreResult {
    let data = value.as_str().ok_or("Invalid action data")?;
    let reply = if verb == "open" {
        sdk::open(ctx, data).await?
    } else {
        sdk::copy(ctx, data).await?
    };
    checked(reply, "Tezbar could not complete the requested action")?;
    let mut response = sdk::unchanged();
    if verb == "copy" {
        toast(&mut response, "success", "Copied to Clipboard", "");
    }
    Ok(response)
}
