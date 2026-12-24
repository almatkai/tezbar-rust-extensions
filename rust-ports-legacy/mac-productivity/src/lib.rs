mod bear;
mod craft;
mod files;
mod folders;

use serde_json::{json, Map, Value};
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

const RUN: &str = "extension:run-command";
const SEARCH: &str = "extension:search-text-changed";
const ACTION: &str = "extension:invoke-action";
const REFRESH: &str = "extension:refresh-session";

pub enum Port {
    Files,
    Folders,
    Bear(bear::Tray),
    Craft,
}

impl Port {
    pub fn bear() -> Self {
        Self::Bear(bear::Tray::default())
    }
}

impl Extension for Port {
    fn id(&self) -> &'static str {
        match self {
            Self::Files => "com.tezbar.native.easy-new-file",
            Self::Folders => "com.tezbar.native.open-folders",
            Self::Bear(_) => "com.tezbar.native.bear",
            Self::Craft => "com.tezbar.native.craftdocs",
        }
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        match self {
            Self::Files => files::COMMANDS,
            Self::Folders => folders::COMMANDS,
            Self::Bear(_) => bear::COMMANDS,
            Self::Craft => craft::COMMANDS,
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
            if !cfg!(target_os = "macos") {
                return Err("This extension requires macOS".into());
            }
            match operation {
                "extension:dispose-session" => return Ok(sdk::unchanged()),
                RUN => *state = json!({"prefs":payload["preferences"],"query":""}),
                SEARCH => {
                    let query = text(payload, "searchText");
                    if query.len() > 1024 || query.contains('\0') {
                        return Err("Invalid search query".into());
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
            let data = text(&route, "value");
            match text(&route, "verb") {
                "open" => return open(ctx, data).await,
                "copy" => {
                    return effect(ctx, "host.clipboard.write", json!({"text":data}))
                        .await
                        .map(|_| sdk::unchanged())
                }
                "reveal" => {
                    return effect(ctx, "host.shell.reveal", json!({"path":data}))
                        .await
                        .map(|_| sdk::unchanged())
                }
                _ => (),
            }
            match self {
                Self::Files => files::handle(ctx, command, operation, payload, state, &route).await,
                Self::Folders => folders::handle(ctx, command, operation, state, &route).await,
                Self::Bear(tray) => {
                    bear::handle(ctx, tray, command, operation, payload, state, &route).await
                }
                Self::Craft => craft::handle(ctx, command, operation, payload, state, &route).await,
            }
        })
    }

    fn background_event<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        payload: &'a Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self {
                Self::Bear(tray) => tray.activate(ctx, payload).await,
                _ => Err("Unknown background action".into()),
            }
        })
    }
}

pub async fn run(port: Port) -> Result<(), String> {
    tezbar_visible_replies::serve(port).await
}

fn text<'a>(data: &'a Value, key: &str) -> &'a str {
    data[key].as_str().unwrap_or_default()
}

fn pref<'a>(data: &'a Value, key: &str, default: &'a str) -> &'a str {
    data[key].as_str().unwrap_or(default)
}

fn home() -> Result<PathBuf, String> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or("Home directory is unavailable".into())
}

fn path(value: &str) -> Result<PathBuf, String> {
    if value == "~" {
        return home();
    }
    if let Some(relative) = value.strip_prefix("~/") {
        return Ok(home()?.join(relative));
    }
    let path = PathBuf::from(value);
    if !path.is_absolute() || value.contains('\0') {
        return Err("Enter an absolute path".into());
    }
    Ok(path)
}

fn name(path: &Path) -> &str {
    path.file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
}

fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type":kind,"props":props,"children":children})
}

fn row(kind: &str, id: &str, title: &str, subtitle: &str, actions: Vec<String>) -> Value {
    node(
        kind,
        json!({"id":id,"title":title,"subtitle":subtitle,"actionIds":actions}),
        vec![],
    )
}

fn collection(
    grid: Option<u64>,
    query: &str,
    placeholder: &str,
    mut rows: Vec<Value>,
    empty: &str,
) -> Value {
    let kind = if grid.is_some() { "Grid" } else { "List" };
    if rows.is_empty() {
        rows.push(node(
            &format!("{kind}.EmptyView"),
            json!({"title":empty}),
            vec![],
        ));
    }
    node(
        kind,
        json!({"columns":grid,"searchText":query,"searchBarPlaceholder":placeholder,
        "filtering":false,"__hasServerSearch":true}),
        rows,
    )
}

fn field(kind: &str, id: &str, title: &str, default: Value, required: bool) -> Value {
    node(
        kind,
        json!({"id":id,"title":title,"label":title,"defaultValue":default,"required":required}),
        vec![],
    )
}

fn dropdown(
    id: &str,
    title: &str,
    default: &str,
    choices: impl IntoIterator<Item = (String, String)>,
) -> Value {
    let mut field = field("Form.Dropdown", id, title, json!(default), true);
    field["children"] = Value::Array(
        choices
            .into_iter()
            .map(|(value, title)| {
                node(
                    "Form.Dropdown.Item",
                    json!({"value":value,"title":title}),
                    vec![],
                )
            })
            .collect(),
    );
    field
}

#[derive(Default)]
struct View {
    actions: Vec<Value>,
    routes: Map<String, Value>,
}

impl View {
    fn add(&mut self, title: &str, kind: &str, verb: &str, value: Value) -> String {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = format!("action-{}", NEXT.fetch_add(1, Ordering::Relaxed));
        self.routes
            .insert(id.clone(), json!({"verb":verb,"value":value}));
        self.actions
            .push(json!({"id":id,"title":title,"kind":kind}));
        id
    }

    fn button(&mut self, title: &str, verb: &str, value: impl Into<Value>) -> String {
        self.add(title, "Action", verb, value.into())
    }

    fn finish(self, state: &mut Value, title: &str, root: Value) -> Value {
        state["actions"] = Value::Object(self.routes);
        sdk::view(title, root, self.actions)
    }

    fn form(
        mut self,
        state: &mut Value,
        title: &str,
        label: &str,
        verb: &str,
        fields: Vec<Value>,
    ) -> Value {
        let id = self.add(label, "submit-form", verb, Value::Null);
        self.finish(
            state,
            title,
            node("Form", json!({"submitActionId":id}), fields),
        )
    }
}

async fn effect(ctx: &ExtensionContext, method: &str, params: Value) -> CoreResult {
    let reply = ctx.host(method, params).await?;
    if reply == false || reply["ok"] == false || reply["success"] == false {
        return Err(format!("Tezbar could not complete {method}"));
    }
    Ok(reply)
}

async fn open(ctx: &ExtensionContext, target: &str) -> CoreResult {
    effect(ctx, "host.shell.open", json!({"target":target})).await?;
    Ok(sdk::unchanged())
}

fn link(prefix: &str, fields: &[(&str, &str)]) -> String {
    let query = fields
        .iter()
        .map(|(key, value)| format!("{key}={}", sdk::encode_component(value)))
        .collect::<Vec<_>>()
        .join("&");
    format!("{prefix}?{query}")
}

async fn system(binary: &str, args: &[&str]) -> Result<String, String> {
    let output = tokio::time::timeout(
        Duration::from_secs(8),
        tokio::process::Command::new(binary)
            .kill_on_drop(true)
            .args(args)
            .output(),
    )
    .await
    .map_err(|_| format!("{binary} timed out"))?
    .map_err(|err| format!("Could not run {binary}: {err}"))?;
    if !output.status.success() {
        return Err(format!("{binary} failed"));
    }
    String::from_utf8(output.stdout).map_err(|_| format!("{binary} returned invalid text"))
}

async fn sqlite(db: &Path, query: &str) -> Result<Vec<Value>, String> {
    if !db.is_file() {
        return Err("Local search database is unavailable".into());
    }
    let filename = db.to_str().ok_or("Database path is not Unicode")?;
    let json = system(
        "/usr/bin/sqlite3",
        &["-init", "/dev/null", "-readonly", "-json", filename, query],
    )
    .await
    .map_err(|_| {
        "Could not read the local SQLite search index. Check permissions and app version."
    })?;
    if json.trim().is_empty() {
        return Ok(vec![]);
    }
    serde_json::from_str(&json)
        .map_err(|_| "The local SQLite search index returned invalid data".into())
}

fn sql_string(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}
