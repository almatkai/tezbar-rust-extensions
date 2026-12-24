mod devdocs;
mod laravel;
mod stack;
mod ui;
mod web;

use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

const RUN: &str = "extension:run-command";
const SEARCH: &str = "extension:search-text-changed";
const ACTION: &str = "extension:invoke-action";
const REFRESH: &str = "extension:refresh-session";
const MORE: &str = "extension:load-more";

#[derive(Clone, Copy)]
pub enum Port {
    Laravel,
    DevDocs,
    StackExchange,
}

#[derive(Default)]
struct Services {
    devdocs: devdocs::Catalogs,
    stack: stack::Service,
}

struct Adapter {
    port: Port,
    services: Services,
}

impl Extension for Adapter {
    fn id(&self) -> &'static str {
        match self.port {
            Port::Laravel => "com.tezbar.native.laravel-docs",
            Port::DevDocs => "com.tezbar.native.devdocs",
            Port::StackExchange => "com.tezbar.native.stackoverflow",
        }
    }

    fn commands(&self) -> &'static [&'static str] {
        match self.port {
            Port::Laravel => &["index"],
            Port::DevDocs => &["search-docsets", "search-entries", "import-docs"],
            Port::StackExchange => &["commandSearchStackOverflow"],
        }
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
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
            match operation {
                "extension:dispose-session" => return Ok(sdk::unchanged()),
                RUN => {
                    *state = json!({"query":"","preferences":payload["preferences"]});
                }
                _ => {
                    if payload["preferences"].is_object() {
                        state["preferences"] = payload["preferences"].clone();
                    }
                }
            }
            let route = match operation {
                ACTION => {
                    let route = state["routes"]
                        .get(ui::text(payload, "actionId"))
                        .ok_or("Action is no longer available")?;
                    route.clone()
                }
                SEARCH => {
                    let query = ui::text(payload, "searchText");
                    if query.len() > 512 {
                        return Err("Search text exceeds 512 bytes".into());
                    }
                    state["query"] = json!(query);
                    state["limit"] = Value::Null;
                    Value::Null
                }
                RUN | REFRESH | MORE => Value::Null,
                _ => return Err("Unsupported operation".into()),
            };
            let action = ui::text(&route, "verb");
            let data = &route["data"];
            match self.port {
                Port::Laravel => {
                    laravel::handle(ctx, operation, payload, state, action, data).await
                }
                Port::DevDocs => {
                    self.services
                        .devdocs
                        .handle(ctx, command, operation, payload, state, action, data)
                        .await
                }
                Port::StackExchange => {
                    self.services
                        .stack
                        .handle(ctx, operation, payload, state, action, data)
                        .await
                }
            }
        })
    }
}

pub async fn run(port: Port) -> Result<(), String> {
    tezbar_visible_replies::serve(Adapter {
        port,
        services: Services::default(),
    })
    .await
}
