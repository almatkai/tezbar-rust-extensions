mod homeassistant;
mod http;
mod ollama;
mod registry;
mod ui;

use reqwest::Client;
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

const RUN: &str = "extension:run-command";
const SEARCH: &str = "extension:search-text-changed";
const ACTION: &str = "extension:invoke-action";
const REFRESH: &str = "extension:refresh-session";

#[derive(Clone, Copy)]
pub enum Provider {
    Ollama,
    HomeAssistant,
    Registry,
}

struct Port {
    provider: Provider,
    client: Client,
    menus: Arc<homeassistant::Menus>,
}

pub async fn run(provider: Provider) -> Result<(), String> {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--fixture-network")
    {
        if cfg!(feature = "fixture-network") {
            println!("loopback-only");
            return Ok(());
        }
        return Err("This binary was built without fixture networking.".into());
    }
    tezbar_visible_replies::serve(Port {
        provider,
        client: http::client()?,
        menus: Arc::default(),
    })
    .await
}

impl Extension for Port {
    fn id(&self) -> &'static str {
        match self.provider {
            Provider::Ollama => "com.tezbar.native.raycast-ollama",
            Provider::HomeAssistant => "com.tezbar.native.homeassistant",
            Provider::Registry => "com.tezbar.native.model-context-protocol-registry",
        }
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        match self.provider {
            Provider::Ollama => include!("ollama_commands.rs"),
            Provider::HomeAssistant => include!("homeassistant_commands.rs"),
            Provider::Registry => include!("registry_commands.rs"),
        }
    }

    fn initialize<'a>(&'a self, ctx: &'a ExtensionContext) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if matches!(self.provider, Provider::HomeAssistant) {
                self.menus.initialize(ctx);
            }
            Ok(json!({"ready":true}))
        })
    }

    fn background_event<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        params: &'a Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if matches!(self.provider, Provider::HomeAssistant) {
                self.menus.event(ctx, &self.client, params).await?;
            }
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
            if !matches!(operation, RUN | SEARCH | ACTION | REFRESH) {
                return Ok(sdk::unchanged());
            }
            if operation == RUN {
                *state = json!({});
            }
            let route = if operation == ACTION {
                state["actions"]
                    .get(text(payload, "actionId"))
                    .cloned()
                    .ok_or("Action is no longer available.")?
            } else {
                Value::Null
            };
            let result = match self.provider {
                Provider::Ollama => {
                    ollama::handle(self, ctx, command, operation, payload, state, &route).await
                }
                Provider::HomeAssistant => {
                    homeassistant::handle(self, ctx, command, operation, payload, state, &route)
                        .await
                }
                Provider::Registry => {
                    registry::handle(self, ctx, operation, payload, state, &route).await
                }
            };
            if operation == ACTION {
                Ok(result.unwrap_or_else(|message| ui::error_toast(&message)))
            } else {
                result
            }
        })
    }
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn rows(value: &Value) -> Result<&[Value], String> {
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| "Unexpected provider response.".into())
}

async fn host(ctx: &ExtensionContext, method: &str, payload: Value) -> CoreResult {
    let result = ctx.host(method, payload).await?;
    if result == false || result["success"] == false || result["ok"] == false {
        return Err("Tezbar could not complete the desktop action.".into());
    }
    Ok(result)
}

async fn confirm(ctx: &ExtensionContext, title: &str, message: &str) -> Result<bool, String> {
    let result = ctx
        .host(
            "host.dialog.confirm",
            json!({"title":title,"message":message,
        "buttons":["Cancel","Confirm"],"defaultId":0,"cancelId":0,"type":"warning"}),
        )
        .await?;
    Ok(result["response"].as_u64() == Some(1))
}

async fn open(ctx: &ExtensionContext, url: &url::Url) -> CoreResult {
    host(ctx, "host.shell.open", json!({"target":url.as_str()})).await?;
    Ok(sdk::unchanged())
}

async fn launch(ctx: &ExtensionContext, command: &str, context: Value) -> CoreResult {
    host(
        ctx,
        "host.window.launchCommand",
        json!({"commandName":command,"launchContext":context}),
    )
    .await
}

async fn clipboard(ctx: &ExtensionContext, text: &str, paste: bool) -> CoreResult {
    let method = if paste {
        "host.clipboard.pasteText"
    } else {
        "host.clipboard.write"
    };
    host(ctx, method, json!({"text":text})).await?;
    Ok(sdk::unchanged())
}
