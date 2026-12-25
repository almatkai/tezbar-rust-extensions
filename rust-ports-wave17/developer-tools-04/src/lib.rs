mod ado_search;
mod app_store_connect;
mod kit;
mod netlify;
mod secrets;
mod tray;

use serde_json::Value;
use tezbar_port_kit::reply;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "netlify" => Port {
            id: "com.tezbar.native.netlify",
            commands: &["agent-runs", "build-status", "find-local-sites", "invite-team-members", "search-domains", "search-audit-log", "search-docs", "search-sites", "search-team-members"],
        },
        "app-store-connect" => Port {
            id: "com.tezbar.native.app-store-connect",
            commands: &["appStatus", "testFlightBuilds", "testInformation", "showGroups", "teamMembers", "manageTeams"],
        },
        "ado-search" => Port {
            id: "com.tezbar.native.ado-search",
            commands: &["search-ado-repos", "my-work-items", "sprint-work-items", "search-work-items", "create-work-item", "search-ado-pipelines", "search-my-pull-requests", "search-my-pbis", "menu-bar"],
        },
        _ => return None,
    })
}

struct Adapter(&'static str, Port);

impl Extension for Adapter {
    fn id(&self) -> &'static str {
        self.1.id
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        self.1.commands
    }

    fn initialize<'a>(&'a self, ctx: &'a ExtensionContext) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if self.0 == tray::OWNER {
                tray::start(ctx)?;
            }
            Ok(serde_json::json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(tray::restored(ctx, params))
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(tray::clicked(ctx, params))
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        op: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            let before = reply::before(op, state);
            let result = match (self.0, command) {
                (tray::OWNER, tray::KEY) => return tray::handle(ctx, op, payload).await,
                ("netlify", _) => netlify::handle(ctx, command, op, payload, state).await,
                ("app-store-connect", _) => app_store_connect::handle(ctx, command, op, payload, state).await,
                (tray::OWNER, _) => {
                    if op == "extension:run-command" {
                        tray::learn_account(&payload["preferences"]);
                    }
                    ado_search::handle(ctx, command, op, payload, state).await
                }
                _ => Err("Unknown extension".into()),
            };
            reply::settle(before, state, result)
        })
    }
}

pub async fn run(slug: &'static str) -> Result<(), String> {
    let port = port(slug).ok_or("Unknown extension")?;
    sdk::serve(Adapter(slug, port)).await
}
