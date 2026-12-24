mod confluence;
mod http;
mod menu;
mod notion;
mod toggl;
mod ui;
mod zoom;

use reqwest::Client;
use serde_json::{json, Value};
use std::{path::Path, sync::Arc};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use url::Url;

const RUN: &str = "extension:run-command";
const SEARCH: &str = "extension:search-text-changed";
const ACTION: &str = "extension:invoke-action";
const REFRESH: &str = "extension:refresh-session";

#[derive(Clone, Copy)]
pub enum Provider {
    Toggl,
    Notion,
    Confluence,
    Zoom,
}

struct Port {
    provider: Provider,
    client: Client,
    menu: Arc<menu::Tray>,
    zoom_tokens: zoom::Tokens,
    settings: tokio::sync::Mutex<()>,
}

pub async fn run(provider: Provider) -> Result<(), String> {
    if std::env::args().nth(1).as_deref() == Some("--network-mode") {
        println!(
            "{}",
            if cfg!(feature = "fixture-network") {
                "fixture-loopback-only"
            } else {
                "production"
            }
        );
        return Ok(());
    }
    tezbar_visible_replies::serve(Port {
        provider,
        client: http::client()?,
        menu: Arc::default(),
        zoom_tokens: zoom::Tokens::default(),
        settings: tokio::sync::Mutex::new(()),
    })
    .await
}

impl Extension for Port {
    fn id(&self) -> &'static str {
        match self.provider {
            Provider::Toggl => "com.tezbar.native.toggl-track",
            Provider::Notion => "com.tezbar.native.search-notion",
            Provider::Confluence => "com.tezbar.native.confluence",
            Provider::Zoom => "com.tezbar.native.zoom",
        }
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        match self.provider {
            Provider::Toggl => &[
                "index",
                "createTimeEntry",
                "stopTimeEntry",
                "updateTimeEntry",
                "manageWorkspaces",
                "manageTags",
                "manageClients",
                "menuBar",
                "manageProjects",
            ],
            Provider::Notion => &["commandSearchNotion"],
            Provider::Confluence => &[
                "search",
                "people",
                "recent",
                "popular",
                "go",
                "switch-site",
                "new-page",
                "new-blog",
                "new-whiteboard",
            ],
            Provider::Zoom => &[
                "schedule-meeting",
                "start-meeting",
                "upcoming-meetings",
                "join-meeting",
                "this-week-meetings",
            ],
        }
    }

    fn initialize<'a>(&'a self, ctx: &'a ExtensionContext) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            self.menu.initialize(ctx);
            Ok(json!({"ready":true}))
        })
    }

    fn background_event<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        params: &'a Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            self.menu.event(ctx, params).await?;
            Ok(json!(true))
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
            if !matches!(operation, RUN | ACTION | SEARCH | REFRESH) {
                return Ok(sdk::unchanged());
            }
            if operation == RUN {
                *state = json!({"query":initial_query(payload)});
            }
            if operation == SEARCH {
                state["query"] = json!(limited_query(text(payload, "searchText")));
                state["cursor"] = Value::Null;
            }
            let route = if operation == ACTION {
                match state["actions"].get(text(payload, "actionId")) {
                    Some(route) => route.clone(),
                    None => return Ok(ui::error_toast("This action is no longer available.")),
                }
            } else {
                Value::Null
            };
            let result = async {
                match text(&route, "verb") {
                    "open" => {
                        return open(
                            ctx,
                            &http::link(route["data"].as_str().unwrap_or_default())
                                .ok_or("Invalid link.")?,
                        )
                        .await
                    }
                    "copy" => {
                        return clipboard(ctx, route["data"].as_str().unwrap_or_default()).await
                    }
                    _ => {}
                }
                if matches!(command, "menuBar" | "this-week-meetings") {
                    if matches!(operation, RUN | REFRESH) {
                        self.menu
                            .activate(self, ctx, command, &payload["preferences"])
                            .await?;
                    }
                    return Ok(sdk::unchanged());
                }
                let mut input = Command {
                    ctx,
                    operation,
                    payload,
                    state,
                    route: &route,
                };
                match self.provider {
                    Provider::Toggl => toggl::handle(self, command, &mut input).await,
                    Provider::Notion => notion::handle(self, &mut input).await,
                    Provider::Confluence => confluence::handle(self, command, &mut input).await,
                    Provider::Zoom => zoom::handle(self, command, &mut input).await,
                }
            }
            .await;
            if operation == ACTION {
                Ok(result.unwrap_or_else(|message| ui::error_toast(&message)))
            } else {
                result
            }
        })
    }
}

struct Command<'a> {
    ctx: &'a ExtensionContext,
    operation: &'a str,
    payload: &'a Value,
    state: &'a mut Value,
    route: &'a Value,
}

impl Command<'_> {
    fn verb(&self) -> &str {
        text(self.route, "verb")
    }
    fn data(&self) -> &Value {
        &self.route["data"]
    }
    fn form(&self) -> &Value {
        &self.payload["formValues"]
    }
    fn query(&self) -> &str {
        text(self.state, "query")
    }

    fn prefs(&mut self) -> Value {
        // Later operations may omit preferences. Keep them in process session memory.
        if self.payload["preferences"].is_object() {
            self.state["prefs"] = self.payload["preferences"].clone();
        }
        self.state["prefs"].clone()
    }
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn pick<'a>(value: &'a Value, keys: &[&str]) -> &'a str {
    keys.iter()
        .map(|key| text(value, key))
        .find(|s| !s.is_empty())
        .unwrap_or("")
}

fn required<'a>(value: &'a Value, key: &str, label: &str) -> Result<&'a str, String> {
    let value = text(value, key).trim();
    if value.is_empty() || value.len() > 4096 || value.chars().any(char::is_control) {
        return Err(format!("Enter a valid {label}."));
    }
    Ok(value)
}

fn array(value: &Value) -> Result<&[Value], String> {
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| "Unexpected provider response.".into())
}

fn limited_query(query: &str) -> String {
    ui::clean(query.trim(), 250)
}

fn initial_query(payload: &Value) -> String {
    limited_query(pick(payload, &["searchText", "text"]))
}

async fn host(ctx: &ExtensionContext, method: &str, payload: Value) -> CoreResult {
    let result = ctx.host(method, payload).await?;
    if result == false || result["success"] == false || result["ok"] == false {
        return Err("Tezbar could not complete the desktop action.".into());
    }
    Ok(result)
}

async fn open(ctx: &ExtensionContext, url: &Url) -> CoreResult {
    host(ctx, "host.shell.open", json!({"target":url.as_str()})).await?;
    Ok(sdk::unchanged())
}

async fn clipboard(ctx: &ExtensionContext, value: &str) -> CoreResult {
    host(ctx, "host.clipboard.write", json!({"text":value})).await?;
    Ok(notice("Copied to Clipboard"))
}

async fn confirm(ctx: &ExtensionContext, title: &str, message: &str) -> Result<bool, String> {
    let result = ctx.host("host.dialog.confirm", json!({
        "title":title,"message":message,"type":"warning","buttons":["Cancel","Confirm"],"cancelId":0,"defaultId":0
    })).await?;
    Ok(result == true || result["response"] == 1)
}

fn notice(title: &str) -> Value {
    with_notice(sdk::unchanged(), title)
}

fn with_notice(mut result: Value, title: &str) -> Value {
    result["effects"] = json!([{"kind":"toast","style":"success","title":title}]);
    result
}

fn read_setting(path: &Path, name: &str) -> Result<String, String> {
    match std::fs::read_to_string(path.join(name)) {
        Ok(value) if value.len() <= 4096 => Ok(value),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        _ => Err("Could not read the local selection.".into()),
    }
}

fn write_setting(path: &Path, name: &str, value: &str) -> Result<(), String> {
    let temp = path.join(format!("{name}.tmp"));
    let result = (|| -> std::io::Result<()> {
        std::fs::create_dir_all(path)?;
        std::fs::write(&temp, value)?;
        std::fs::rename(&temp, path.join(name))
    })();
    result.map_err(|_| "Could not save the local selection.".into())
}
