use serde_json::{json, Map, Value};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

mod dash;
mod facetime;
mod xcode;

const RUN: &str = "extension:run-command";
const SEARCH: &str = "extension:search-text-changed";
const ACTION: &str = "extension:invoke-action";
const REFRESH: &str = "extension:refresh-session";
const MORE: &str = "extension:load-more";
const DISPOSE: &str = "extension:dispose-session";

#[derive(Clone, Copy)]
pub enum Port {
    Dash,
    Xcode,
    FaceTime,
}

struct Adapter {
    port: Port,
    claims: Claims,
}
type Claims = Mutex<HashMap<String, HashSet<String>>>;

struct Dispatch<'a> {
    claims: &'a Claims,
    session: &'a str,
    id: &'a str,
}

impl Dispatch<'_> {
    // SDK session state rolls back on error or cancellation. Effect claims
    // must outlive that transaction to avoid replay after an ambiguous reply.
    fn claim(&self) -> Result<(), String> {
        let mut sessions = self.claims.lock().map_err(|_| "Action state unavailable")?;
        let claims = sessions.entry(self.session.to_owned()).or_default();
        if claims.len() >= 4096 || !claims.insert(self.id.to_owned()) {
            return Err("Action has already been used. Refresh and select it again.".into());
        }
        Ok(())
    }
}

impl Extension for Adapter {
    fn id(&self) -> &'static str {
        match self.port {
            Port::Dash => "com.tezbar.native.dash",
            Port::Xcode => "com.tezbar.native.xcode",
            Port::FaceTime => "com.tezbar.native.facetime",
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
            Port::Dash => dash::COMMANDS,
            Port::Xcode => xcode::COMMANDS,
            Port::FaceTime => &["call"],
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
            let session = text(payload, "sessionId");
            match operation {
                RUN => {
                    *state = json!({"query":"","preferences":payload["preferences"],"arguments":payload["argumentValues"]})
                }
                SEARCH => state["query"] = json!(validated(text(payload, "searchText"), 2048)?),
                DISPOSE => {
                    self.claims
                        .lock()
                        .map_err(|_| "Action state unavailable")?
                        .remove(session);
                    return Ok(sdk::unchanged());
                }
                ACTION | REFRESH | MORE => {}
                _ => return Err("Unsupported operation".into()),
            }
            let id = text(payload, "actionId");
            let route = if operation == ACTION {
                state["actions"]
                    .get(id)
                    .cloned()
                    .ok_or("Action is no longer available")?
            } else {
                Value::Null
            };
            let dispatch = Dispatch {
                claims: &self.claims,
                session,
                id,
            };
            let target = text(&route, "value");
            let effect = match text(&route, "verb") {
                "open" => Some(("host.shell.open", json!({"target":target}))),
                "reveal" => Some(("host.shell.reveal", json!({"path":target}))),
                "copy" => Some(("host.clipboard.write", json!({"text":target}))),
                _ => None,
            };
            if let Some((method, params)) = effect {
                acknowledged(ctx, method, params).await?;
                return Ok(sdk::unchanged());
            }
            match self.port {
                Port::Dash => dash::handle(ctx, command, operation, state, &route, &dispatch).await,
                Port::Xcode => {
                    xcode::handle(ctx, command, operation, payload, state, &route, &dispatch).await
                }
                Port::FaceTime => facetime::handle(ctx, operation, state, &route, &dispatch).await,
            }
        })
    }
}

pub async fn run(port: Port) -> Result<(), String> {
    tezbar_visible_replies::serve(Adapter {
        port,
        claims: Claims::default(),
    })
    .await
}
fn text<'a>(obj: &'a Value, key: &str) -> &'a str {
    obj[key].as_str().unwrap_or("")
}

fn validated(value: &str, max: usize) -> Result<&str, String> {
    if value.len() > max || value.contains('\0') {
        return Err("Input is too long or contains NUL".into());
    }
    Ok(value)
}

fn home() -> Result<PathBuf, String> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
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
        return Err("Enter an absolute path or a path starting with ~/".into());
    }
    Ok(path)
}
fn matches_query(query: &str, fields: &[&str]) -> bool {
    let fields: Vec<_> = fields.iter().map(|field| field.to_lowercase()).collect();
    query
        .to_lowercase()
        .split_whitespace()
        .all(|term| fields.iter().any(|field| field.contains(term)))
}
fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type":kind,"props":props,"children":children})
}
fn empty(title: &str, description: &str, actions: Vec<String>) -> Value {
    node(
        "List.EmptyView",
        json!({"title":title,"description":description,"actionIds":actions}),
        vec![],
    )
}
fn row(id: &str, title: &str, subtitle: &str, actions: Vec<String>) -> Value {
    node(
        "List.Item",
        json!({"id":id,"title":title,"subtitle":subtitle,"actionIds":actions}),
        vec![],
    )
}

#[derive(Default)]
struct View {
    actions: Vec<Value>,
    routes: Map<String, Value>,
}
impl View {
    fn bind(&mut self, title: &str, kind: &str, verb: &str, value: Value) -> String {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = format!("action-{}", NEXT.fetch_add(1, Ordering::Relaxed));
        self.routes
            .insert(id.clone(), json!({"verb":verb,"value":value}));
        self.actions
            .push(json!({"id":id,"title":title,"kind":kind}));
        id
    }
    fn action(&mut self, title: &str, verb: &str, value: impl Into<Value>) -> String {
        self.bind(title, "Action", verb, value.into())
    }
    fn submit(&mut self, title: &str, verb: &str, value: Value) -> String {
        self.bind(title, "submit-form", verb, value)
    }
    fn finish(self, title: &str, root: Value, state: &mut Value) -> Value {
        state["actions"] = Value::Object(self.routes);
        sdk::view(title, root, self.actions)
    }
    fn list(self, title: &str, placeholder: &str, rows: Vec<Value>, state: &mut Value) -> Value {
        self.finish(title, node("List", json!({"searchBarPlaceholder":placeholder,"searchText":state["query"],"filtering":false,"__hasServerSearch":true}), rows), state)
    }
}

async fn acknowledged(ctx: &ExtensionContext, method: &str, params: Value) -> Result<(), String> {
    let reply = ctx.host(method, params).await?;
    let accepted = match method {
        "host.clipboard.write" | "host.window.visibility" => {
            reply == true || reply["ok"] == true || reply["success"] == true
        }
        _ => reply["ok"] == true,
    };
    if !accepted || reply["ok"] == false || reply["success"] == false {
        return Err(format!("{} did not acknowledge the operation", method));
    }
    Ok(())
}
async fn open(ctx: &ExtensionContext, target: &str) -> Result<(), String> {
    acknowledged(ctx, "host.shell.open", json!({"target":target})).await
}
async fn confirm(
    ctx: &ExtensionContext,
    title: &str,
    message: &str,
    button: &str,
) -> Result<bool, String> {
    let reply = ctx
        .host(
            "host.dialog.confirm",
            json!({
                "title":title,"message":message,"buttons":["Cancel",button],"type":"warning"
            }),
        )
        .await?;
    match reply["response"].as_i64() {
        Some(1) => Ok(true),
        Some(0) => Ok(false),
        _ => Err("Invalid confirmation acknowledgement".into()),
    }
}
async fn apps(ctx: &ExtensionContext) -> Result<Vec<Value>, String> {
    ctx.host("host.apps.list", json!({}))
        .await?
        .as_array()
        .cloned()
        .ok_or("Invalid app inventory".into())
}

async fn process(
    program: impl AsRef<Path>,
    args: &[&str],
    cwd: Option<&Path>,
    seconds: u64,
) -> Result<String, String> {
    let program = program.as_ref();
    let mut command = tokio::process::Command::new(program);
    command.args(args).kill_on_drop(true);
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    let output = tokio::time::timeout(Duration::from_secs(seconds), command.output())
        .await
        .map_err(|_| format!("{} timed out", program.display()))?
        .map_err(|error| format!("Cannot run {}: {error}", program.display()))?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "{} failed: {}",
            program.display(),
            error.trim().chars().take(500).collect::<String>()
        ));
    }
    String::from_utf8(output.stdout).map_err(|_| "The application returned invalid UTF-8".into())
}

async fn applescript(script: &str, argv: &[&str], seconds: u64) -> Result<String, String> {
    let mut args = vec!["-e", script, "--"];
    args.extend_from_slice(argv);
    process("/usr/bin/osascript", &args, None, seconds).await
}
#[cfg(feature = "protocol-fixtures")]
fn fixture(name: &str) -> Option<PathBuf> {
    std::env::var_os("TEZBAR_APP_WORKFLOWS_FIXTURES").map(|root| PathBuf::from(root).join(name))
}
