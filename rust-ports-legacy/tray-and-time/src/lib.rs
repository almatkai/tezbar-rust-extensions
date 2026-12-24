use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

pub mod one_thing;
pub mod time_tracking;

pub const RUN: &str = "extension:run-command";
pub const SEARCH: &str = "extension:search-text-changed";
pub const ACTION: &str = "extension:invoke-action";
pub const REFRESH: &str = "extension:refresh-session";
pub const DISPOSE: &str = "extension:dispose-session";

pub enum Port {
    OneThing(one_thing::OneThing),
    TimeTracking,
}

impl Port {
    pub fn one_thing() -> Self {
        Self::OneThing(one_thing::OneThing::default())
    }
}

impl Extension for Port {
    fn id(&self) -> &'static str {
        match self {
            Self::OneThing(_) => "com.tezbar.native.one-thing",
            Self::TimeTracking => "com.tezbar.native.time-tracking",
        }
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        match self {
            Self::OneThing(_) => {
                if cfg!(target_os = "macos") {
                    one_thing::COMMANDS
                } else {
                    &[]
                }
            }
            Self::TimeTracking => time_tracking::COMMANDS,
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
                return Ok(sdk::unchanged());
            }
            match operation {
                RUN => {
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
                Self::OneThing(ot) => {
                    ot.handle(ctx, command, operation, payload, state, &route)
                        .await
                }
                Self::TimeTracking => {
                    time_tracking::handle(ctx, command, operation, payload, state, &route).await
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
            match self {
                Self::OneThing(ot) => ot.background_activate(ctx, params).await,
                Self::TimeTracking => Err("Background activation unsupported".into()),
            }
        })
    }

    fn background_event<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        params: &'a Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self {
                Self::OneThing(ot) => ot.background_event(ctx, params).await,
                Self::TimeTracking => Err("Background event unsupported".into()),
            }
        })
    }
}

pub async fn run(port: Port) -> Result<(), String> {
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

pub async fn hide_window(ctx: &ExtensionContext) -> Result<(), String> {
    if ctx
        .granted_capabilities
        .iter()
        .any(|c| c == "window" || c == "window.visibility" || c == "host.window.visibility")
    {
        let _ = ctx
            .host("host.window.visibility", json!({"visible": false}))
            .await;
    }
    Ok(())
}

pub async fn pop_to_root(ctx: &ExtensionContext) {
    if ctx.supports("navigation.session.v1")
        && ctx
            .granted_capabilities
            .iter()
            .any(|c| c == "host.navigation.popToRoot" || c == "navigation.popToRoot")
    {
        let _ = ctx.pop_to_root(true).await;
    }
}

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}
