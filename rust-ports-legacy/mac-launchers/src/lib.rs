use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

pub mod drafts;
pub mod keyboard_maestro;
pub mod screen_saver;
pub mod shortcuts_search;

pub const RUN: &str = "extension:run-command";
pub const SEARCH: &str = "extension:search-text-changed";
pub const ACTION: &str = "extension:invoke-action";
pub const REFRESH: &str = "extension:refresh-session";
pub const MORE: &str = "extension:load-more";
pub const DISPOSE: &str = "extension:dispose-session";

#[derive(Clone, Copy)]
pub enum Port {
    ScreenSaver,
    KeyboardMaestro,
    Drafts,
    ShortcutsSearch,
}

pub struct Adapter {
    port: Port,
    drafts: drafts::DispatchFence,
    shortcuts: shortcuts_search::ShortcutsService,
}

impl Adapter {
    pub fn new(port: Port) -> Self {
        Self {
            port,
            drafts: drafts::DispatchFence::default(),
            shortcuts: shortcuts_search::ShortcutsService::default(),
        }
    }
}

impl Extension for Adapter {
    fn id(&self) -> &'static str {
        match self.port {
            Port::ScreenSaver => "com.tezbar.native.screen-saver",
            Port::KeyboardMaestro => "com.tezbar.native.list-keyboard-maestro-macros",
            Port::Drafts => "com.tezbar.native.drafts",
            Port::ShortcutsSearch => "com.tezbar.native.shortcuts-search",
        }
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        match self.port {
            Port::ScreenSaver => {
                if cfg!(target_os = "macos") {
                    screen_saver::COMMANDS
                } else {
                    &[]
                }
            }
            Port::KeyboardMaestro => {
                if cfg!(target_os = "macos") {
                    keyboard_maestro::COMMANDS
                } else {
                    &[]
                }
            }
            Port::Drafts => {
                if cfg!(target_os = "macos") {
                    drafts::COMMANDS
                } else {
                    &[]
                }
            }
            Port::ShortcutsSearch => {
                if cfg!(target_os = "macos") {
                    shortcuts_search::COMMANDS
                } else {
                    &[]
                }
            }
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
                if matches!(self.port, Port::Drafts) {
                    self.drafts.dispose(text(payload, "sessionId"));
                }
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
                ACTION | REFRESH | MORE => {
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
            match self.port {
                Port::ScreenSaver => screen_saver::handle(ctx, command, operation).await,
                Port::KeyboardMaestro => {
                    keyboard_maestro::handle(ctx, command, operation, payload, state, &route).await
                }
                Port::Drafts => {
                    self.drafts
                        .handle(ctx, command, operation, payload, state, &route)
                        .await
                }
                Port::ShortcutsSearch => {
                    self.shortcuts
                        .handle(ctx, command, operation, payload, state, &route)
                        .await
                }
            }
        })
    }
}

pub async fn run(port: Port) -> Result<(), String> {
    tezbar_visible_replies::serve(Adapter::new(port)).await
}

pub fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

pub fn opt_text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value[key].as_str().map(str::trim).filter(|s| !s.is_empty())
}

pub fn pref_bool(state: &Value, key: &str) -> bool {
    let val = &state["preferences"][key];
    val.as_bool()
        .unwrap_or_else(|| val.as_str().is_some_and(|s| s == "true"))
}

pub fn pref_str<'a>(state: &'a Value, key: &str) -> &'a str {
    state["preferences"][key].as_str().unwrap_or_default()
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
    navigation_title: Option<&str>,
    is_showing_detail: bool,
    server_search: bool,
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
        "filtering": !server_search,
        "__hasServerSearch": server_search,
    });
    if let Some(title) = navigation_title {
        props["navigationTitle"] = json!(title);
    }
    if is_showing_detail {
        props["isShowingDetail"] = json!(true);
    }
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
        "actionIds": actions,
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
    pub fn add_route(&mut self, verb: &str, value: Value) -> String {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = format!("action-{}", NEXT.fetch_add(1, Ordering::Relaxed));
        self.routes
            .insert(id.clone(), json!({"verb": verb, "value": value}));
        id
    }

    pub fn add(&mut self, title: &str, kind: &str, verb: &str, value: Value) -> String {
        let id = self.add_route(verb, value);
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

    pub fn section_name(&mut self, name: &str) {
        if let Some(a) = self.actions.last_mut() {
            a["section"] = json!(name);
        }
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

    pub fn dropdown(
        &mut self,
        tooltip: &str,
        selected: &str,
        verb: &str,
        options: impl IntoIterator<Item = (String, String)>,
    ) -> Value {
        let id = self.add_route(verb, Value::Null);
        node(
            "List.Dropdown",
            json!({"tooltip": tooltip, "value": selected, "actionId": id}),
            options
                .into_iter()
                .map(|(value, title)| {
                    node(
                        "List.Dropdown.Item",
                        json!({"value": value, "title": title}),
                        vec![],
                    )
                })
                .collect(),
        )
    }

    pub fn finish(self, state: &mut Value, title: &str, root: Value) -> Value {
        state["actions"] = Value::Object(self.routes);
        sdk::view(title, root, self.actions)
    }

    pub fn form(
        self,
        state: &mut Value,
        title: &str,
        fields: Vec<Value>,
        back_action_id: Option<String>,
    ) -> Value {
        let mut props = json!({"navigationTitle": title});
        if let Some(back) = back_action_id {
            props["backActionId"] = json!(back);
        }
        let root = node("Form", props, fields);
        self.finish(state, title, root)
    }
}

pub fn toast(reply: &mut Value, style: &str, title: &str, message: &str) {
    reply["effects"] =
        json!([{"kind": "toast", "style": style, "title": title, "message": message}]);
}

pub fn checked(reply: Value, error: &str) -> CoreResult {
    if reply == false || reply["ok"] == false || reply["success"] == false {
        return Err(error.into());
    }
    Ok(reply)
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

pub async fn hide_window(ctx: &ExtensionContext) {
    if ctx
        .granted_capabilities
        .iter()
        .any(|c| c == "window" || c == "window.visibility" || c == "host.window.visibility")
    {
        let _ = ctx
            .host("host.window.visibility", json!({"visible": false}))
            .await;
    }
}

pub async fn show_window(ctx: &ExtensionContext) {
    if ctx
        .granted_capabilities
        .iter()
        .any(|c| c == "window" || c == "window.visibility" || c == "host.window.visibility")
    {
        let _ = ctx
            .host("host.window.visibility", json!({"visible": true}))
            .await;
    }
}

pub async fn pop_to_root(ctx: &ExtensionContext, clear_search: bool) {
    if ctx.supports("navigation.session.v1")
        && ctx
            .granted_capabilities
            .iter()
            .any(|c| c == "host.navigation.popToRoot" || c == "navigation.popToRoot")
    {
        let _ = ctx.pop_to_root(clear_search).await;
    }
}

pub fn text_reply(reply: &Value) -> String {
    reply
        .as_str()
        .or_else(|| reply["text"].as_str())
        .unwrap_or_default()
        .to_owned()
}

pub async fn run_osascript(
    language: Option<&str>,
    script: &str,
    args: &[&str],
    timeout_secs: u64,
) -> Result<String, String> {
    let mut cmd = tokio::process::Command::new("/usr/bin/osascript");
    if let Some(lang) = language {
        cmd.arg("-l").arg(lang);
    }
    cmd.arg("-e").arg(script);
    if !args.is_empty() {
        cmd.arg("--").args(args);
    }
    cmd.kill_on_drop(true);
    let output = tokio::time::timeout(std::time::Duration::from_secs(timeout_secs), cmd.output())
        .await
        .map_err(|_| "AppleScript timed out".to_string())?
        .map_err(|e| format!("Failed to invoke osascript: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            format!("osascript exited with {}", output.status)
        } else {
            stderr
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

#[cfg(feature = "fixture")]
pub fn fixture_log(entry: &Value) -> Result<(), String> {
    use std::io::Write;
    let Some(path) = std::env::var_os("TEZBAR_FIXTURE_EFFECT_LOG") else {
        return Ok(());
    };
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    let line = serde_json::to_string(entry).map_err(|e| e.to_string())?;
    writeln!(file, "{line}").map_err(|e| e.to_string())
}

#[cfg(feature = "fixture")]
pub fn fixture_mode() -> bool {
    std::env::var_os("TEZBAR_FIXTURE_EFFECT_LOG").is_some()
        || std::env::var_os("TEZBAR_FIXTURE_MODE").is_some()
}
