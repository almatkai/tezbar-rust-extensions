pub mod kaomoji;
pub mod link_cleaner;
pub mod tldr;
pub mod ui;
pub mod year_progress;

use serde_json::{json, Value};
use std::sync::{Arc, OnceLock};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

pub const RUN: &str = "extension:run-command";
pub const SEARCH: &str = "extension:search-text-changed";
pub const ACTION: &str = "extension:invoke-action";
pub const REFRESH: &str = "extension:refresh-session";
pub const LOAD_MORE: &str = "extension:load-more";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Port {
    YearInProgress,
    LinkCleaner,
    KaomojiSearch,
    Tldr,
}

struct PortAdapter {
    port: Port,
    tray: Arc<year_progress::TrayState>,
    client: OnceLock<Result<reqwest::Client, String>>,
}

impl PortAdapter {
    fn new(port: Port) -> Self {
        Self {
            port,
            tray: Arc::default(),
            client: OnceLock::new(),
        }
    }

    fn http_client(&self) -> Result<&reqwest::Client, String> {
        self.client
            .get_or_init(tldr::build_client)
            .as_ref()
            .map_err(Clone::clone)
    }
}

impl Extension for PortAdapter {
    fn id(&self) -> &'static str {
        match self.port {
            Port::YearInProgress => "com.tezbar.native.year-in-progress",
            Port::LinkCleaner => "com.tezbar.native.link-cleaner",
            Port::KaomojiSearch => "com.tezbar.native.kaomoji-search",
            Port::Tldr => "com.tezbar.native.tldr",
        }
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        match self.port {
            Port::YearInProgress => &[
                "show-year-progress",
                "year-in-progress",
                "index",
                "x-in-progress",
            ],
            Port::LinkCleaner => &["clean-selected-text", "clean-clipboard-text"],
            Port::KaomojiSearch => &["index"],
            Port::Tldr => &["search"],
        }
    }

    fn initialize<'a>(&'a self, ctx: &'a ExtensionContext) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if self.port == Port::YearInProgress {
                self.tray.initialize(ctx);
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        params: &'a Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.port {
                Port::YearInProgress => year_progress::background_activate(&self.tray, ctx, params).await,
                _ => Err("Background activation unsupported".into()),
            }
        })
    }

    fn background_event<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        params: &'a Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.port {
                Port::YearInProgress => year_progress::background_event(&self.tray, ctx, params).await,
                _ => Err("Background event unsupported".into()),
            }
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
            if operation == "extension:dispose-session" {
                return Ok(sdk::unchanged());
            }
            if !matches!(operation, RUN | SEARCH | ACTION | REFRESH | LOAD_MORE) {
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
                if query.len() > 1024 {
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
                Port::YearInProgress => {
                    year_progress::handle(ctx, &self.tray, command, operation, payload, state, &route)
                        .await
                }
                Port::LinkCleaner => link_cleaner::handle(ctx, command, operation, state).await,
                Port::KaomojiSearch => {
                    kaomoji::handle(ctx, command, operation, payload, state, &route).await
                }
                Port::Tldr => {
                    let client = self.http_client()?;
                    tldr::handle(ctx, client, command, operation, payload, state, &route).await
                }
            }
        })
    }
}

pub async fn run(port: Port) -> Result<(), String> {
    tezbar_visible_replies::serve(PortAdapter::new(port)).await
}
