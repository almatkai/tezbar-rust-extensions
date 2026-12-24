use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

mod devutils;
mod files;
mod menu_bar;
mod shottr;

const RUN: &str = "extension:run-command";
const SEARCH: &str = "extension:search-text-changed";
const ACTION: &str = "extension:invoke-action";
const REFRESH: &str = "extension:refresh-session";

pub enum Port {
    FileManager,
    DevUtils,
    Shottr,
    ToggleMenuBar,
}

impl Extension for Port {
    fn id(&self) -> &'static str {
        match self {
            Self::FileManager => "com.tezbar.native.file-manager",
            Self::DevUtils => "com.tezbar.native.devutils",
            Self::Shottr => "com.tezbar.native.shottr",
            Self::ToggleMenuBar => "com.tezbar.native.toggle-menu-bar",
        }
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        match self {
            Self::FileManager => &["manage-files"],
            Self::DevUtils => devutils::commands(),
            Self::Shottr => {
                if cfg!(target_os = "macos") {
                    shottr::COMMANDS
                } else {
                    &[]
                }
            }
            Self::ToggleMenuBar => {
                if cfg!(target_os = "macos") {
                    &["toggle", "select-menu-bar-mode"]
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
            if operation == "extension:dispose-session" {
                return Ok(sdk::unchanged());
            }
            match operation {
                RUN => *state = json!({"preferences":payload["preferences"], "query":""}),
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
            match self {
                Self::FileManager => files::handle(ctx, operation, payload, state, &route).await,
                Self::DevUtils => devutils::handle(ctx, command, operation).await,
                Self::Shottr => shottr::handle(ctx, command, operation, payload).await,
                Self::ToggleMenuBar => {
                    menu_bar::handle(ctx, command, operation, payload, state, &route).await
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

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type":kind,"props":props,"children":children})
}

fn row(id: &str, title: &str, subtitle: &str, actions: Vec<String>) -> Value {
    node(
        "List.Item",
        json!({"id":id,"title":title,"subtitle":subtitle,"actionIds":actions}),
        vec![],
    )
}

fn list(placeholder: &str, query: &str, rows: Vec<Value>) -> Value {
    node(
        "List",
        json!({"searchText":query,"searchBarPlaceholder":placeholder,
        "filtering":false,"__hasServerSearch":true}),
        rows,
    )
}

#[derive(Default)]
struct View {
    actions: Vec<Value>,
    routes: Map<String, Value>,
}

impl View {
    fn action(&mut self, title: &str, verb: &str, value: Value) -> String {
        self.action_with_kind(title, "Action", verb, value)
    }

    fn action_with_kind(&mut self, title: &str, kind: &str, verb: &str, value: Value) -> String {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = format!("action-{}", NEXT.fetch_add(1, Ordering::Relaxed));
        self.routes
            .insert(id.clone(), json!({"verb":verb,"value":value}));
        self.actions
            .push(json!({"id":id,"title":title,"kind":kind}));
        id
    }

    fn finish(self, state: &mut Value, title: &str, root: Value) -> Value {
        state["actions"] = Value::Object(self.routes);
        sdk::view(title, root, self.actions)
    }

    fn shortcut(&mut self, key: &str, modifiers: &[&str]) {
        if let Some(action) = self.actions.last_mut() {
            action["shortcut"] = json!({"key":key,"modifiers":modifiers});
        }
    }
}

fn checked(reply: Value, message: &str) -> Result<Value, String> {
    if reply == false || reply["ok"] == false || reply["success"] == false {
        return Err(message.into());
    }
    Ok(reply)
}

async fn hide(ctx: &ExtensionContext) -> Result<(), String> {
    checked(
        ctx.host("host.window.visibility", json!({"visible":false}))
            .await?,
        "Could not close Tezbar",
    )?;
    Ok(())
}

async fn app_installed(
    ctx: &ExtensionContext,
    bundle: &str,
    fallback_name: Option<&str>,
) -> Result<bool, String> {
    let apps = ctx.host("host.apps.list", json!({})).await?;
    let apps = apps
        .as_array()
        .ok_or("Tezbar did not return the installed applications")?;
    Ok(apps.iter().any(|app| {
        app["bundleId"].as_str() == Some(bundle)
            || fallback_name.is_some_and(|name| app["name"].as_str() == Some(name))
    }))
}
