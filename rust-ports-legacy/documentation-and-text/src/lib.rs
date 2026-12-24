pub mod dad_jokes;
pub mod fancy_text;
pub mod placeholder;
pub mod ui;

use serde_json::{json, Value};
use std::sync::OnceLock;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

pub const RUN: &str = "extension:run-command";
pub const SEARCH: &str = "extension:search-text-changed";
pub const ACTION: &str = "extension:invoke-action";
pub const REFRESH: &str = "extension:refresh-session";
pub(crate) const MAX_QUERY_BYTES: usize = 2048;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Port {
    DadJokes,
    FancyText,
    Placeholder,
}

struct PortAdapter {
    port: Port,
    client: OnceLock<Result<reqwest::Client, String>>,
}

impl PortAdapter {
    fn new(port: Port) -> Self {
        Self {
            port,
            client: OnceLock::new(),
        }
    }

    fn http_client(&self) -> Result<&reqwest::Client, String> {
        self.client
            .get_or_init(ui::build_client)
            .as_ref()
            .map_err(Clone::clone)
    }
}

impl Extension for PortAdapter {
    fn id(&self) -> &'static str {
        match self.port {
            Port::DadJokes => "com.tezbar.native.dad-jokes",
            Port::FancyText => "com.tezbar.native.fancy-text",
            Port::Placeholder => "com.tezbar.native.placeholder",
        }
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        match self.port {
            Port::DadJokes => &["index"],
            Port::FancyText => &["generate-fancy-text"],
            Port::Placeholder => &["search-placeholder-images", "random-placeholder-image"],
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
            if !matches!(operation, RUN | SEARCH | ACTION | REFRESH) {
                return Err("Unsupported operation".into());
            }
            if operation == RUN {
                *state = json!({
                    "preferences": payload["preferences"],
                    "query": ""
                });
            } else if payload["preferences"].is_object() {
                state["preferences"] = payload["preferences"].clone();
            }
            if operation == SEARCH {
                let query = ui::text(payload, "searchText");
                if query.len() > MAX_QUERY_BYTES {
                    return Err("Search text is too long".into());
                }
                state["query"] = json!(query);
            }
            let route = if operation == ACTION {
                state["actions"]
                    .get(ui::text(payload, "actionId"))
                    .cloned()
                    .ok_or("Action is no longer available")?
            } else {
                Value::Null
            };

            match self.port {
                Port::DadJokes => {
                    let client = self.http_client()?;
                    dad_jokes::handle(ctx, client, command, operation, state, &route).await
                }
                Port::FancyText => fancy_text::handle(ctx, command, operation, state, &route).await,
                Port::Placeholder => {
                    let client = self.http_client()?;
                    placeholder::handle(ctx, client, command, operation, payload, state, &route)
                        .await
                }
            }
        })
    }
}

pub async fn run(port: Port) -> Result<(), String> {
    tezbar_visible_replies::serve(PortAdapter::new(port)).await
}
