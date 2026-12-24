use serde_json::{json, Map, Value};
use std::{
    collections::{hash_map::DefaultHasher, HashMap},
    hash::{Hash, Hasher},
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

mod anybox;
mod logseq;
mod screen_studio;
mod snippetslab;

const RUN: &str = "extension:run-command";
const SEARCH: &str = "extension:search-text-changed";
const ACTION: &str = "extension:invoke-action";
const REFRESH: &str = "extension:refresh-session";

#[derive(Clone, Copy)]
pub enum Port {
    SnippetsLab,
    Logseq,
    Anybox,
    ScreenStudio,
}

struct Adapter(Port, CommitFence);

#[derive(Default)]
struct CommitFence {
    serial: AtomicU64,
    consumed: Mutex<HashMap<u64, u64>>,
}

#[derive(Clone, Copy)]
struct WriteLease {
    session: u64,
    nonce: u64,
}

impl WriteLease {
    fn from_route(state: &Value, route: &Value) -> Result<Self, String> {
        Ok(Self {
            session: state["commitSession"]
                .as_u64()
                .ok_or("Missing write session")?,
            nonce: route["commitNonce"].as_u64().ok_or("Missing write route")?,
        })
    }
}

impl CommitFence {
    fn next(&self) -> u64 {
        self.serial.fetch_add(1, Ordering::Relaxed) + 1
    }

    fn used(&self, lease: WriteLease) -> bool {
        self.consumed
            .lock()
            .unwrap()
            .get(&lease.session)
            .is_some_and(|nonce| lease.nonce <= *nonce)
    }

    fn consume(&self, lease: WriteLease) -> bool {
        // Only SDK-owned session state can supply this generation and route.
        // The SDK can roll that state back on cancellation, so consumption lives here.
        let mut consumed = self.consumed.lock().unwrap();
        let previous = consumed.entry(lease.session).or_default();
        if lease.nonce <= *previous {
            return false;
        }
        *previous = lease.nonce;
        true
    }

    fn dispose(&self, state: &Value) {
        if let Some(session) = state["commitSession"].as_u64() {
            self.consumed.lock().unwrap().remove(&session);
        }
    }
}

impl Extension for Adapter {
    fn id(&self) -> &'static str {
        match self.0 {
            Port::SnippetsLab => "com.tezbar.native.snippetslab",
            Port::Logseq => "com.tezbar.native.logseq",
            Port::Anybox => "com.tezbar.native.anybox",
            Port::ScreenStudio => "com.tezbar.native.screen-studio",
        }
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        if !cfg!(target_os = "macos") {
            return &[];
        }
        match self.0 {
            Port::SnippetsLab => snippetslab::COMMANDS,
            Port::Logseq => logseq::COMMANDS,
            Port::Anybox => anybox::COMMANDS,
            Port::ScreenStudio => screen_studio::COMMANDS,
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
            if !self.commands().contains(&command) {
                return Err("Unknown command".into());
            }
            let route = match operation {
                RUN => {
                    *state = json!({"preferences":payload["preferences"], "actions":{}, "query":"",
                        "commitSession":self.1.next()});
                    Value::Null
                }
                SEARCH => {
                    state["query"] = json!(input(text(payload, "searchText"))?);
                    Value::Null
                }
                ACTION => state["actions"]
                    .get(text(payload, "actionId"))
                    .cloned()
                    .ok_or("Action is no longer available")?,
                REFRESH => Value::Null,
                "extension:dispose-session" => {
                    self.1.dispose(state);
                    return Ok(sdk::unchanged());
                }
                "extension:load-more" => return Ok(sdk::unchanged()),
                _ => return Err("Unsupported operation".into()),
            };
            match self.0 {
                Port::SnippetsLab => snippetslab::handle(ctx, operation, state, &route).await,
                Port::Logseq => {
                    logseq::handle(ctx, command, operation, payload, state, &route, &self.1).await
                }
                Port::Anybox => {
                    anybox::handle(ctx, command, operation, payload, state, &route, &self.1).await
                }
                Port::ScreenStudio => screen_studio::handle(ctx, command, operation).await,
            }
        })
    }
}

pub async fn run(port: Port) -> Result<(), String> {
    tezbar_visible_replies::serve(Adapter(port, CommitFence::default())).await
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}
fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn pref<'a>(state: &'a Value, key: &str) -> &'a str {
    text(&state["preferences"], key)
}
fn flag(value: &Value, key: &str, default: bool) -> bool {
    value[key]
        .as_bool()
        .or_else(|| value[key].as_str()?.parse().ok())
        .unwrap_or(default)
}
fn input(value: &str) -> Result<&str, String> {
    if value.len() > 16 * 1024 || value.contains('\0') {
        return Err("Input is too long or contains a NUL character".into());
    }
    Ok(value)
}
fn absolute(value: &str) -> Result<PathBuf, String> {
    let path = if let Some(rest) = value.strip_prefix("~/") {
        PathBuf::from(std::env::var_os("HOME").ok_or("Home directory unavailable")?).join(rest)
    } else {
        PathBuf::from(value)
    };
    if !path.is_absolute() {
        return Err("Set an absolute path in extension preferences".into());
    }
    Ok(path)
}

fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type":kind,"props":props,"children":children})
}
fn item(id: &str, title: &str, subtitle: &str, actions: Vec<String>) -> Value {
    node(
        "List.Item",
        json!({"id":id,"title":title,"subtitle":subtitle,"actionIds":actions}),
        vec![],
    )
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
        json!({"searchBarPlaceholder":placeholder, "searchText":text(state,"query"),
        "__hasServerSearch":true, "filtering":false}),
        rows,
    )
}
fn field(kind: &str, id: &str, title: &str, default_value: &str) -> Value {
    node(
        kind,
        json!({"id":id,"title":title,"defaultValue":default_value}),
        vec![],
    )
}
fn dropdown(id: &str, title: &str, options: &[(String, String)], default_value: &str) -> Value {
    node(
        "Form.Dropdown",
        json!({"id":id,"title":title,"defaultValue":default_value}),
        options
            .iter()
            .map(|(value, title)| {
                node(
                    "Form.Dropdown.Item",
                    json!({"value":value,"title":title}),
                    vec![],
                )
            })
            .collect(),
    )
}
fn row_id(value: impl Hash) -> String {
    let mut hash = DefaultHasher::new();
    value.hash(&mut hash);
    format!("{:016x}", hash.finish())
}
#[derive(Default)]
struct View {
    actions: Vec<Value>,
    routes: Map<String, Value>,
}
impl View {
    fn action(&mut self, row: &str, title: &str, verb: &str, value: &str) -> String {
        self.bind(row, title, "Action", verb, value)
    }
    fn submit_once(&mut self, title: &str, verb: &str, value: &str, nonce: u64) -> String {
        self.bind_once("form", title, "submit-form", verb, value, nonce)
    }
    fn bind_once(
        &mut self,
        row: &str,
        title: &str,
        kind: &str,
        verb: &str,
        value: &str,
        nonce: u64,
    ) -> String {
        let id = format!("{verb}-{}-{nonce}", row_id((row, value)));
        self.routes.insert(
            id.clone(),
            json!({"verb":verb,"value":value,"commitNonce":nonce}),
        );
        self.actions
            .push(json!({"id":id,"title":title,"kind":kind}));
        id
    }
    fn bind(&mut self, row: &str, title: &str, kind: &str, verb: &str, value: &str) -> String {
        let id = format!("{verb}-{}", row_id((row, value)));
        self.routes
            .insert(id.clone(), json!({"verb":verb,"value":value}));
        self.actions
            .push(json!({"id":id,"title":title,"kind":kind}));
        id
    }
    fn form(
        self,
        title: &str,
        fields: Vec<Value>,
        actions: Vec<String>,
        state: &mut Value,
    ) -> Value {
        self.finish(
            title,
            node("Form", json!({"actionIds":actions}), fields),
            state,
        )
    }
    fn finish(self, title: &str, root: Value, state: &mut Value) -> Value {
        state["actions"] = Value::Object(self.routes);
        sdk::view(title, root, self.actions)
    }
}
async fn require_ack(ctx: &ExtensionContext, method: &str, params: Value) -> Result<(), String> {
    let result = ctx.host(method, params).await?;
    if result != true && result["ok"] != true && result["success"] != true {
        return Err(format!(
            "Tezbar did not acknowledge {}",
            method.trim_start_matches("host.")
        ));
    }
    Ok(())
}
async fn open(ctx: &ExtensionContext, target: &str) -> CoreResult {
    require_ack(ctx, "host.shell.open", json!({"target":target})).await?;
    Ok(sdk::unchanged())
}
async fn transfer(ctx: &ExtensionContext, verb: &str, value: &str) -> CoreResult {
    let method = if verb == "paste" {
        "host.clipboard.pasteText"
    } else {
        "host.clipboard.write"
    };
    require_ack(ctx, method, json!({"text":value})).await?;
    Ok(sdk::unchanged())
}
async fn hide(ctx: &ExtensionContext) -> Result<(), String> {
    let result = ctx
        .host("host.window.visibility", json!({"visible":false}))
        .await?;
    if !result.is_null() && result != true && result["ok"] != true {
        return Err("Tezbar did not acknowledge hiding the window".into());
    }
    Ok(())
}
fn description(message: &str) -> Value {
    node("Form.Description", json!({"text":message}), vec![])
}
fn literal_markdown(value: &str) -> String {
    value.lines().map(|line| format!("    {line}\n")).collect()
}
fn matches_query(query: &str, value: &str) -> bool {
    let value = value.to_lowercase();
    query
        .to_lowercase()
        .split_whitespace()
        .all(|term| value.contains(term))
}
