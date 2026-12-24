use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

pub mod quick_notes;

pub const RUN: &str = "extension:run-command";
pub const SEARCH: &str = "extension:search-text-changed";
pub const ACTION: &str = "extension:invoke-action";
pub const REFRESH: &str = "extension:refresh-session";
pub const DISPOSE: &str = "extension:dispose-session";

pub enum Port {
    QuickNotes,
}

impl Extension for Port {
    fn id(&self) -> &'static str {
        match self {
            Self::QuickNotes => "com.tezbar.native.quick-notes",
        }
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        match self {
            Self::QuickNotes => quick_notes::COMMANDS,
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
            if operation == DISPOSE {
                quick_notes::revoke_submit_token(state);
                return Ok(sdk::unchanged());
            }
            match operation {
                RUN => {
                    quick_notes::revoke_submit_token(state);
                    *state = json!({
                        "preferences": payload["preferences"],
                        "arguments": payload["argumentValues"],
                        "launchContext": payload["launchContext"],
                        "query": "",
                    });
                }
                SEARCH => {
                    let query = text(payload, "searchText");
                    if query.len() > 1024 || query.contains('\0') {
                        return Err("Search query is invalid".into());
                    }
                    state["query"] = json!(query);
                }
                ACTION | REFRESH => {
                    if payload["preferences"].is_object() {
                        state["preferences"] = payload["preferences"].clone();
                    }
                }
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
            match self {
                Self::QuickNotes => {
                    quick_notes::handle(ctx, command, operation, payload, state, &route).await
                }
            }
        })
    }
}

pub async fn run(port: Port) -> Result<(), String> {
    #[cfg(feature = "fixture-desktop")]
    if std::env::args().nth(1).as_deref() == Some("--desktop-fixture-info") {
        println!("fixture-desktop");
        return Ok(());
    }
    tezbar_visible_replies::serve(port).await
}

pub fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

pub fn opt_text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value[key].as_str().map(str::trim).filter(|s| !s.is_empty())
}

pub fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type": kind, "props": props, "children": children})
}

pub fn list(
    placeholder: &str,
    query: &str,
    mut rows: Vec<Value>,
    empty_title: &str,
    empty_description: Option<&str>,
    accessory: Option<Value>,
) -> Value {
    if rows.is_empty() {
        let mut props = json!({"title": empty_title});
        if let Some(desc) = empty_description {
            props["description"] = json!(desc);
        }
        rows.push(node("List.EmptyView", props, vec![]));
    }
    let mut props = json!({
        "searchText": query,
        "searchBarPlaceholder": placeholder,
        "filtering": false,
        "__hasServerSearch": true
    });
    if let Some(acc) = accessory {
        props["searchBarAccessory"] = acc;
    }
    node("List", props, rows)
}

pub fn row(
    id: &str,
    title: &str,
    subtitle: &str,
    actions: Vec<String>,
    accessories: Vec<Value>,
    detail: Option<Value>,
    icon: Option<Value>,
) -> Value {
    let mut props = json!({
        "id": id,
        "title": title,
        "subtitle": subtitle,
        "actionIds": actions
    });
    if !accessories.is_empty() {
        props["accessories"] = Value::Array(accessories);
    }
    if let Some(icon) = icon {
        props["icon"] = icon;
    }
    let children = detail.into_iter().collect();
    node("List.Item", props, children)
}

pub fn section(title: &str, subtitle: &str, children: Vec<Value>) -> Value {
    node(
        "List.Section",
        json!({"title": title, "subtitle": subtitle}),
        children,
    )
}

pub fn field(kind: &str, id: &str, title: &str, default: Value, required: bool) -> Value {
    node(
        kind,
        json!({"id": id, "title": title, "label": title, "defaultValue": default, "required": required}),
        vec![],
    )
}

pub fn dropdown_field(
    id: &str,
    title: &str,
    default: &str,
    choices: impl IntoIterator<Item = (String, String)>,
) -> Value {
    let mut f = field("Form.Dropdown", id, title, json!(default), false);
    f["children"] = Value::Array(
        choices
            .into_iter()
            .map(|(value, label)| {
                node(
                    "Form.Dropdown.Item",
                    json!({"value": value, "title": label}),
                    vec![],
                )
            })
            .collect(),
    );
    f
}

pub fn tag_picker_field(
    id: &str,
    title: &str,
    default: &[String],
    choices: impl IntoIterator<Item = (String, String)>,
) -> Value {
    let mut f = field("Form.TagPicker", id, title, json!(default), false);
    f["children"] = Value::Array(
        choices
            .into_iter()
            .map(|(value, label)| {
                node(
                    "Form.TagPicker.Item",
                    json!({"value": value, "title": label}),
                    vec![],
                )
            })
            .collect(),
    );
    f
}

#[derive(Default)]
pub struct View {
    pub actions: Vec<Value>,
    pub routes: Map<String, Value>,
}

impl View {
    pub fn add(&mut self, title: &str, kind: &str, verb: &str, value: Value) -> String {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = format!("action-{}", NEXT.fetch_add(1, Ordering::Relaxed));
        self.routes
            .insert(id.clone(), json!({"verb": verb, "value": value}));
        self.actions
            .push(json!({"id": id, "title": title, "kind": kind}));
        id
    }

    pub fn action(&mut self, title: &str, verb: &str, value: impl Into<Value>) -> String {
        self.add(title, "Action", verb, value.into())
    }

    pub fn submit(&mut self, title: &str, verb: &str, value: impl Into<Value>) -> String {
        self.add(title, "submit-form", verb, value.into())
    }

    pub fn destructive(&mut self, title: &str, verb: &str, value: impl Into<Value>) -> String {
        let id = self.action(title, verb, value);
        if let Some(a) = self.actions.last_mut() {
            a["style"] = json!("destructive");
        }
        id
    }

    pub fn shortcut(&mut self, key: &str, modifiers: &[&str]) {
        if let Some(a) = self.actions.last_mut() {
            a["shortcut"] = json!({"key": key, "modifiers": modifiers});
        }
    }

    pub fn finish(self, state: &mut Value, title: &str, root: Value) -> Value {
        state["actions"] = Value::Object(self.routes);
        sdk::view(title, root, self.actions)
    }

    pub fn form(self, state: &mut Value, title: &str, fields: Vec<Value>) -> Value {
        let root = node("Form", json!({"navigationTitle": title}), fields);
        self.finish(state, title, root)
    }
}

pub async fn confirm(
    ctx: &ExtensionContext,
    title: &str,
    message: &str,
    confirm_label: &str,
) -> Result<bool, String> {
    let reply = ctx
        .host(
            "host.dialog.confirm",
            json!({
                "title": title,
                "message": message,
                "buttons": ["Cancel", confirm_label]
            }),
        )
        .await?;
    Ok(reply["response"].as_u64() == Some(1) || reply["confirmed"] == true)
}

pub fn now_ms() -> i64 {
    #[cfg(feature = "fixture-desktop")]
    if let Ok(raw) = std::env::var("TEZBAR_FIXTURE_NOW_MS") {
        if let Ok(ms) = raw.trim().parse::<i64>() {
            return ms;
        }
    }
    chrono::Utc::now().timestamp_millis()
}
