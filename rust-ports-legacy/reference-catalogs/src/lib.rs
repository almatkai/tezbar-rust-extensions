pub mod amazon_search;
pub mod lucide_icons;
pub mod mac_app_store_search;
pub mod ui;

use serde_json::{json, Value};
use std::sync::OnceLock;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

pub const RUN: &str = "extension:run-command";
pub const SEARCH: &str = "extension:search-text-changed";
pub const ACTION: &str = "extension:invoke-action";
pub const REFRESH: &str = "extension:refresh-session";
pub const LOAD_MORE: &str = "extension:load-more";
pub const DISPOSE: &str = "extension:dispose-session";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Port {
    AmazonSearch,
    MacAppStoreSearch,
    LucideIcons,
}

struct PortAdapter {
    port: Port,
    client: OnceLock<Result<reqwest::Client, String>>,
    lucide_cache: lucide_icons::IconStore,
}

impl PortAdapter {
    fn new(port: Port) -> Self {
        Self {
            port,
            client: OnceLock::new(),
            lucide_cache: lucide_icons::IconStore::default(),
        }
    }

    fn http_client(&self) -> Result<&reqwest::Client, String> {
        let ua = match self.port {
            Port::AmazonSearch => "tezbar-amazon-search/0.1",
            Port::MacAppStoreSearch => "tezbar-mac-app-store-search/0.1",
            Port::LucideIcons => "tezbar-lucide-icons/0.1",
        };
        self.client
            .get_or_init(|| ui::build_client(ua))
            .as_ref()
            .map_err(Clone::clone)
    }
}

impl Extension for PortAdapter {
    fn id(&self) -> &'static str {
        match self.port {
            Port::AmazonSearch => "com.tezbar.native.amazon-search",
            Port::MacAppStoreSearch => "com.tezbar.native.mac-app-store-search",
            Port::LucideIcons => "com.tezbar.native.lucide-icons",
        }
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        &["index"]
    }

    fn initialize<'a>(&'a self, _ctx: &'a ExtensionContext) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move { Ok(json!({"ready": true})) })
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
            if operation == DISPOSE {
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

            let client = self.http_client()?;
            match self.port {
                Port::AmazonSearch => {
                    amazon_search::handle(ctx, client, command, operation, payload, state, &route)
                        .await
                }
                Port::MacAppStoreSearch => {
                    mac_app_store_search::handle(
                        ctx, client, command, operation, payload, state, &route,
                    )
                    .await
                }
                Port::LucideIcons => {
                    lucide_icons::handle(
                        ctx,
                        client,
                        &self.lucide_cache,
                        command,
                        operation,
                        payload,
                        state,
                        &route,
                    )
                    .await
                }
            }
        })
    }
}

pub async fn run(port: Port) -> Result<(), String> {
    tezbar_visible_replies::serve(PortAdapter::new(port)).await
}
