use serde_json::{json, Map, Value};
use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    path::PathBuf,
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

mod colorslurp;
mod numi;
mod superwhisper;
mod tableplus;

const RUN: &str = "extension:run-command";
const SEARCH: &str = "extension:search-text-changed";
const ACTION: &str = "extension:invoke-action";
const REFRESH: &str = "extension:refresh-session";
const MORE: &str = "extension:load-more";
const DISPOSE: &str = "extension:dispose-session";

#[derive(Clone, Copy)]
pub enum Port {
    TablePlus,
    Numi,
    ColorSlurp,
    Superwhisper,
}

struct Adapter {
    port: Port,
    numi: numi::HistoryRecorder,
}

impl Extension for Adapter {
    fn id(&self) -> &'static str {
        match self.port {
            Port::TablePlus => "com.tezbar.native.tableplus",
            Port::Numi => "com.tezbar.native.numi",
            Port::ColorSlurp => "com.tezbar.native.colorslurp",
            Port::Superwhisper => "com.tezbar.native.superwhisper",
        }
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        if !cfg!(target_os = "macos") {
            return &[];
        }
        match self.port {
            Port::TablePlus => tableplus::COMMANDS,
            Port::Numi => numi::COMMANDS,
            Port::ColorSlurp => colorslurp::COMMANDS,
            Port::Superwhisper => superwhisper::COMMANDS,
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
                RUN => {
                    *state = json!({
                        "preferences": payload["preferences"],
                        "arguments": payload["argumentValues"],
                        "session": payload["sessionId"],
                        "query": "",
                        "actions": {},
                    });
                }
                SEARCH => {
                    let query = input(text(payload, "searchText"))?;
                    state["query"] = json!(query);
                }
                ACTION | REFRESH | MORE => {
                    if payload["preferences"].is_object() {
                        state["preferences"] = payload["preferences"].clone();
                    }
                }
                DISPOSE => {
                    if matches!(self.port, Port::Numi) {
                        self.numi.stop(state);
                    }
                    return Ok(sdk::unchanged());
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
                Port::TablePlus => {
                    tableplus::handle(ctx, command, operation, payload, state, &route).await
                }
                Port::Numi => self.numi.handle(ctx, operation, state, &route).await,
                Port::ColorSlurp => {
                    colorslurp::handle(ctx, command, operation, state, &route).await
                }
                Port::Superwhisper => {
                    superwhisper::handle(ctx, command, operation, state, &route).await
                }
            }
        })
    }
}

pub async fn run(port: Port) -> Result<(), String> {
    tezbar_visible_replies::serve(Adapter {
        port,
        numi: numi::HistoryRecorder::default(),
    })
    .await
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn input(value: &str) -> Result<&str, String> {
    if value.len() > 8192 || value.contains('\0') {
        Err("Input is too long or contains a NUL character".into())
    } else {
        Ok(value)
    }
}

fn pref<'a>(state: &'a Value, key: &str) -> &'a str {
    text(&state["preferences"], key)
}

fn pref_bool(state: &Value, key: &str, default: bool) -> bool {
    let value = &state["preferences"][key];
    value
        .as_bool()
        .or_else(|| value.as_str()?.parse().ok())
        .unwrap_or(default)
}

fn home() -> Result<PathBuf, String> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or("Home directory unavailable".into())
}

fn absolute(value: &str) -> Result<PathBuf, String> {
    let path = if value == "~" {
        home()?
    } else if let Some(relative) = value.strip_prefix("~/") {
        home()?.join(relative)
    } else {
        PathBuf::from(value)
    };
    if !path.is_absolute() {
        return Err("Use an absolute or tilde-prefixed path in preferences".into());
    }
    Ok(path)
}

fn matches_query(query: &str, fields: &[&str]) -> bool {
    let fields: Vec<_> = fields.iter().map(|s| s.to_lowercase()).collect();
    query
        .to_lowercase()
        .split_whitespace()
        .all(|term| fields.iter().any(|s| s.contains(term)))
}

fn stable_id(key: impl Hash) -> String {
    let mut hasher = DefaultHasher::new();
    key.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type": kind, "props": props, "children": children})
}

fn item(id: &str, title: &str, subtitle: &str, actions: Vec<String>) -> Value {
    node(
        "List.Item",
        json!({"id":id,"title":title,"subtitle":subtitle,"actionIds":actions}),
        vec![],
    )
}

fn section(title: &str, rows: Vec<Value>) -> Value {
    node("List.Section", json!({"title":title}), rows)
}

fn empty(title: &str, description: &str) -> Value {
    node(
        "List.EmptyView",
        json!({"title":title,"description":description}),
        vec![],
    )
}

fn list(placeholder: &str, state: &Value, rows: Vec<Value>) -> Value {
    node(
        "List",
        json!({
            "searchBarPlaceholder":placeholder,
            "searchText":text(state,"query"),
            "filtering":false,
            "__hasServerSearch":true,
        }),
        rows,
    )
}

#[derive(Default)]
struct View {
    actions: Vec<Value>,
    routes: Map<String, Value>,
}

impl View {
    fn bind(&mut self, row: &str, verb: &str, value: &str) -> String {
        // The value is part of the binding. An old transcript or target can
        // never resolve to different data after a refresh or filter change.
        let id = format!("{verb}-{}", stable_id((row, value)));
        self.routes
            .insert(id.clone(), json!({"verb":verb,"value":value}));
        id
    }

    fn action(&mut self, row: &str, title: &str, verb: &str, value: &str) -> String {
        let id = self.bind(row, verb, value);
        if !self.actions.iter().any(|action| action["id"] == id) {
            self.actions
                .push(json!({"id":id,"title":title,"kind":"Action"}));
        }
        id
    }

    fn copy_and_paste(&mut self, row: &str, value: &str, paste_first: bool) -> Vec<String> {
        let copy = self.action(row, "Copy to Clipboard", "copy", value);
        let paste = self.action(row, "Paste in Active App", "paste", value);
        if paste_first {
            vec![paste, copy]
        } else {
            vec![copy, paste]
        }
    }

    fn finish(self, title: &str, root: Value, state: &mut Value) -> Value {
        state["actions"] = Value::Object(self.routes);
        sdk::view(title, root, self.actions)
    }
}

async fn effect(ctx: &ExtensionContext, method: &str, params: Value) -> CoreResult {
    let reply = ctx.host(method, params).await?;
    if reply == false || reply["ok"] == false || reply["success"] == false {
        return Err(format!("{} failed", method.trim_start_matches("host.")));
    }
    Ok(reply)
}

async fn open(ctx: &ExtensionContext, target: &str) -> CoreResult {
    effect(ctx, "host.shell.open", json!({"target":target})).await
}

async fn copy(ctx: &ExtensionContext, value: &str) -> CoreResult {
    effect(ctx, "host.clipboard.write", json!({"text":value})).await
}

async fn paste(ctx: &ExtensionContext, value: &str) -> CoreResult {
    effect(ctx, "host.clipboard.pasteText", json!({"text":value})).await
}

async fn visibility(ctx: &ExtensionContext, visible: bool) -> CoreResult {
    effect(ctx, "host.window.visibility", json!({"visible":visible})).await
}

async fn installed(ctx: &ExtensionContext, bundle_ids: &[&str]) -> Result<bool, String> {
    let reply = effect(ctx, "host.apps.list", json!({})).await?;
    Ok(reply
        .as_array()
        .ok_or("Invalid app list from host")?
        .iter()
        .any(|app| {
            let bundle = text(app, "bundleId");
            bundle_ids.iter().any(|id| id.eq_ignore_ascii_case(bundle))
        }))
}

async fn run_process(program: &std::path::Path, arguments: &[&str]) -> Result<String, String> {
    let mut command = tokio::process::Command::new(program);
    command.args(arguments).kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(5), command.output())
        .await
        .map_err(|_| "App integration timed out".to_string())?
        .map_err(|error| format!("Could not run {}: {error}", program.display()))?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        return Err(if error.trim().is_empty() {
            format!("{} exited with {}", program.display(), output.status)
        } else {
            error.trim().chars().take(600).collect()
        });
    }
    String::from_utf8(output.stdout).map_err(|_| "App integration returned invalid UTF-8".into())
}

fn url_with_query(base: &str, parameters: &[(&str, &str)]) -> String {
    if parameters.is_empty() {
        return base.into();
    }
    let query = parameters
        .iter()
        .map(|(key, value)| format!("{key}={}", sdk::encode_component(value)))
        .collect::<Vec<_>>()
        .join("&");
    format!("{base}?{query}")
}

fn plain_markdown(text: &str) -> String {
    // Indented code renders arbitrary local transcript text without links or images.
    text.lines().map(|line| format!("    {line}\n")).collect()
}
