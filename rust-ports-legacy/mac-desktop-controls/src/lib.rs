use serde_json::{json, Map, Value};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tokio::sync::Mutex;

mod better;
mod desktop;
mod display;
mod keyboard;
#[cfg(target_os = "macos")]
mod mac;

const RUN: &str = "extension:run-command";
const SEARCH: &str = "extension:search-text-changed";
const ACTION: &str = "extension:invoke-action";
const REFRESH: &str = "extension:refresh-session";
const DISPOSE: &str = "extension:dispose-session";

#[derive(Clone, Copy)]
pub enum Port {
    DisplayModes,
    Betterdisplay,
    InputSwitcher,
    HideAllApps,
}

struct Worker {
    port: Port,
    display_menu: Arc<Mutex<display::Menu>>,
}

impl Extension for Worker {
    fn id(&self) -> &'static str {
        match self.port {
            Port::DisplayModes => "com.tezbar.native.display-modes",
            Port::Betterdisplay => "com.tezbar.native.betterdisplay",
            Port::InputSwitcher => "com.tezbar.native.input-switcher",
            Port::HideAllApps => "com.tezbar.native.hide-all-apps",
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
            Port::DisplayModes => &["index", "quick-display-mode", display::MENU],
            Port::Betterdisplay => &["manage-displays"],
            Port::InputSwitcher => &["switch", "toggle"],
            Port::HideAllApps => &["index"],
        }
    }

    fn initialize<'a>(&'a self, ctx: &'a ExtensionContext) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if self.commands().contains(&display::MENU) {
                display::Menu::schedule_refresh(ctx, self.display_menu.clone())?;
            }
            Ok(json!({"ready":true}))
        })
    }

    fn background_activate<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        params: &'a Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if !self.commands().contains(&display::MENU) || params["key"] != display::MENU {
                return Err("Unknown Display Modes background lease".into());
            }
            self.display_menu.lock().await.start(ctx, true).await?;
            Ok(json!(true))
        })
    }

    fn background_event<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        params: &'a Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if !self.commands().contains(&display::MENU) {
                return Err("Background event unsupported".into());
            }
            self.display_menu.lock().await.event(ctx, params).await
        })
    }

    fn shutdown<'a>(&'a self, ctx: &'a ExtensionContext) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if let Ok(mut menu) = self.display_menu.try_lock() {
                menu.shutdown(ctx).await?;
            }
            Ok(json!({}))
        })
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
                return Err("Unknown desktop command".into());
            }
            if command == display::MENU {
                return match operation {
                    RUN => {
                        self.display_menu.lock().await.start(ctx, false).await?;
                        Ok(sdk::no_view("Display Modes is available in the menu bar"))
                    }
                    REFRESH => {
                        self.display_menu.lock().await.refresh(ctx).await?;
                        Ok(sdk::unchanged())
                    }
                    _ => Ok(sdk::unchanged()),
                };
            }
            let route = match operation {
                RUN => {
                    *state = json!({
                        "preferences": payload["preferences"],
                        "query": "",
                        "actions": {},
                    });
                    Value::Null
                }
                SEARCH => {
                    state["query"] = json!(text(payload, "searchText"));
                    Value::Null
                }
                ACTION => {
                    let route = state["actions"]
                        .get(text(payload, "actionId"))
                        .cloned()
                        .ok_or("Action expired. Refresh the list and try again.")?;
                    // All action IDs describe one published snapshot. Consuming it also
                    // prevents duplicate callbacks after a cancelled or failed mutation.
                    state["actions"] = json!({});
                    route
                }
                REFRESH => Value::Null,
                DISPOSE | "extension:load-more" => return Ok(sdk::unchanged()),
                _ => return Err("Unsupported desktop operation".into()),
            };
            if operation != RUN && payload["preferences"].is_object() {
                state["preferences"] = payload["preferences"].clone();
            }
            match self.port {
                Port::DisplayModes => {
                    display::handle(ctx, command, operation, payload, state, route).await
                }
                Port::Betterdisplay => better::handle(ctx, state, route).await,
                Port::InputSwitcher => {
                    keyboard::handle(ctx, command, operation, state, route).await
                }
                Port::HideAllApps if operation == RUN => desktop::hide(ctx, state).await,
                Port::HideAllApps => Ok(sdk::unchanged()),
            }
        })
    }
}

pub async fn run(port: Port) -> Result<(), String> {
    tezbar_visible_replies::serve(Worker {
        port,
        display_menu: Arc::default(),
    })
    .await
}

fn text<'a>(object: &'a Value, key: &str) -> &'a str {
    object[key].as_str().unwrap_or_default()
}

fn flag(state: &Value, key: &str) -> bool {
    let value = &state["preferences"][key];
    value
        .as_bool()
        .or_else(|| value.as_str()?.parse().ok())
        .unwrap_or(true)
}

fn matches_query(state: &Value, name: &str) -> bool {
    name.to_lowercase()
        .contains(&text(state, "query").trim().to_lowercase())
}

async fn effect(ctx: &ExtensionContext, method: &str, params: Value) -> CoreResult {
    let response = ctx.host(method, params).await?;
    if response == false || response["ok"] == false {
        return Err(format!("{} failed", method.trim_start_matches("host.")));
    }
    Ok(response)
}

async fn confirm(
    ctx: &ExtensionContext,
    title: &str,
    message: &str,
    button: &str,
) -> Result<bool, String> {
    let reply = effect(
        ctx,
        "host.dialog.confirm",
        json!({
            "title": title, "message": message, "buttons": ["Cancel", button],
        }),
    )
    .await?;
    Ok(reply["response"].as_u64() == Some(1) || reply["confirmed"] == true)
}

async fn close(ctx: &ExtensionContext) -> Result<(), String> {
    effect(ctx, "host.window.visibility", json!({"visible": false})).await?;
    Ok(())
}

async fn checkpoint(ctx: &ExtensionContext) -> Result<(), String> {
    tokio::select! {
        biased;
        _ = ctx.cancelled() => Err("Desktop operation cancelled".into()),
        _ = tokio::task::yield_now() => Ok(()),
    }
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

fn section(title: &str, children: Vec<Value>) -> Value {
    node("List.Section", json!({"title":title}), children)
}

fn empty(title: &str, description: &str, actions: Vec<String>) -> Value {
    node(
        "List.EmptyView",
        json!({"title":title,"description":description,"actionIds":actions}),
        vec![],
    )
}

fn list(state: &Value, placeholder: &str, rows: Vec<Value>) -> Value {
    node(
        "List",
        json!({
            "searchBarPlaceholder":placeholder,"searchText":text(state,"query"),
            "filtering":false,"__hasServerSearch":true,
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
    fn action(&mut self, title: &str, route: Value) -> String {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = format!("desktop-{}", NEXT.fetch_add(1, Ordering::Relaxed));
        self.actions
            .push(json!({"id":id,"title":title,"kind":"Action"}));
        self.routes.insert(id.clone(), route);
        id
    }

    fn finish(self, state: &mut Value, title: &str, root: Value) -> Value {
        state["actions"] = Value::Object(self.routes);
        sdk::view(title, root, self.actions)
    }
}

#[cfg(feature = "fixture")]
mod fixture {
    use serde::{de::DeserializeOwned, Serialize};
    use std::{fs, path::PathBuf};

    pub fn directory() -> Option<PathBuf> {
        std::env::var_os("TEZBAR_DESKTOP_FIXTURE").map(PathBuf::from)
    }

    pub fn read<T: DeserializeOwned>(name: &str) -> Result<T, String> {
        let dir = directory().ok_or("Fixture directory not configured")?;
        let bytes = fs::read(dir.join(name)).map_err(|error| error.to_string())?;
        serde_json::from_slice(&bytes).map_err(|error| error.to_string())
    }

    pub fn write<T: Serialize>(name: &str, value: &T) -> Result<(), String> {
        let dir = directory().ok_or("Fixture directory not configured")?;
        let bytes = serde_json::to_vec(value).map_err(|error| error.to_string())?;
        fs::write(dir.join(name), bytes).map_err(|error| error.to_string())
    }
}
