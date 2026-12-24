use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

mod files;

const RUN: &str = "extension:run-command";
const SEARCH: &str = "extension:search-text-changed";
const ACTION: &str = "extension:invoke-action";
const REFRESH: &str = "extension:refresh-session";

pub struct FileManagerPort;

impl Extension for FileManagerPort {
    fn id(&self) -> &'static str {
        "com.tezbar.native.file-manager"
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        &["manage-files"]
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
            if command != "manage-files" {
                return Err("Unknown File Manager command".into());
            }
            match operation {
                RUN => {
                    *state = json!({
                        "preferences": payload["preferences"],
                        "query": ""
                    });
                }
                SEARCH => {
                    let query = text(payload, "searchText");
                    if query.len() > 1024 {
                        return Err("Search is too long".into());
                    }
                    state["query"] = json!(query);
                }
                ACTION | REFRESH => (),
                _ => return Err("Unsupported operation".into()),
            }
            let route = if operation == ACTION {
                state["actions"]
                    .get(text(payload, "actionId"))
                    .cloned()
                    .ok_or("Action is no longer available")?
            } else {
                Value::Null
            };
            files::handle(ctx, operation, payload, state, &route).await
        })
    }
}

pub async fn run() -> Result<(), String> {
    #[cfg(feature = "fixture-desktop")]
    if std::env::args().nth(1).as_deref() == Some("--desktop-fixture-info") {
        println!("fixture-desktop");
        return Ok(());
    }
    tezbar_visible_replies::serve(FileManagerPort).await
}

pub(crate) fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

pub(crate) fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type": kind, "props": props, "children": children})
}

pub(crate) fn row(id: &str, title: &str, subtitle: &str, actions: Vec<String>) -> Value {
    node(
        "List.Item",
        json!({"id": id, "title": title, "subtitle": subtitle, "actionIds": actions}),
        vec![],
    )
}

pub(crate) fn list(placeholder: &str, query: &str, rows: Vec<Value>) -> Value {
    node(
        "List",
        json!({
            "searchText": query,
            "searchBarPlaceholder": placeholder,
            "filtering": false,
            "__hasServerSearch": true
        }),
        rows,
    )
}

#[derive(Default)]
pub(crate) struct View {
    actions: Vec<Value>,
    routes: Map<String, Value>,
}

impl View {
    pub(crate) fn action(&mut self, title: &str, verb: &str, value: Value) -> String {
        self.action_with_kind(title, "Action", verb, value)
    }

    pub(crate) fn action_with_kind(
        &mut self,
        title: &str,
        kind: &str,
        verb: &str,
        value: Value,
    ) -> String {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = format!("action-{}", NEXT.fetch_add(1, Ordering::Relaxed));
        self.routes
            .insert(id.clone(), json!({"verb": verb, "value": value}));
        self.actions
            .push(json!({"id": id, "title": title, "kind": kind}));
        id
    }

    pub(crate) fn finish(self, state: &mut Value, title: &str, root: Value) -> Value {
        state["actions"] = Value::Object(self.routes);
        sdk::view(title, root, self.actions)
    }

    pub(crate) fn shortcut(&mut self, key: &str, modifiers: &[&str]) {
        if let Some(action) = self.actions.last_mut() {
            action["shortcut"] = json!({"key": key, "modifiers": modifiers});
        }
    }
}

pub(crate) fn checked(reply: Value, message: &str) -> Result<Value, String> {
    if reply == false || reply["ok"] == false || reply["success"] == false {
        return Err(message.into());
    }
    Ok(reply)
}
