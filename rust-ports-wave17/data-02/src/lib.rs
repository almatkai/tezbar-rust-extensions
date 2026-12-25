mod better_uptime;
mod monitor_mate;
mod railway;
mod abstract_api;
mod minion_ipsum;
mod james_webb_space_telescope;
mod metabase;
mod firebase_import_export;
mod sec_filings_search;
mod fathom_analytics;
mod papersize;
mod files;
mod kit;
mod secrets;
mod tab;
mod tray;

use railway::LastDeploy;
use serde_json::{json, Value};
use tezbar_port_kit::reply;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "better-uptime" => Port {
            id: "com.tezbar.native.better-uptime",
            commands: &["monitors", "add-monitor", "monitor-current-tab", "incidents", "add-incident", "heartbeats", "add-heartbeat", "on-call-schedule", "switch-team"],
        },
        "monitor-mate" => Port {
            id: "com.tezbar.native.monitor-mate",
            commands: &["index", "add-resource", "check-status"],
        },
        "railway" => Port {
            id: "com.tezbar.native.railway",
            commands: &["railway-projects", "railway-templates", "railway-usage", "railway-last-deploy"],
        },
        "abstract-api" => Port {
            id: "com.tezbar.native.abstract-api",
            commands: &["ip-geolocation", "holidays", "exchange-rates", "company-enrichment", "timezone", "avatars", "screenshot", "scrape"],
        },
        "minion-ipsum" => Port {
            id: "com.tezbar.native.minion-ipsum",
            commands: &["minion-ipsum"],
        },
        "james-webb-space-telescope" => Port {
            id: "com.tezbar.native.james-webb-space-telescope",
            commands: &["james-webb-space-telescope"],
        },
        "metabase" => Port {
            id: "com.tezbar.native.metabase",
            commands: &["search-questions"],
        },
        "firebase-import-export" => Port {
            id: "com.tezbar.native.firebase-import-export",
            commands: &["firebase-export", "firebase-import"],
        },
        "sec-filings-search" => Port {
            id: "com.tezbar.native.sec-filings-search",
            commands: &["index"],
        },
        "fathom-analytics" => Port {
            id: "com.tezbar.native.fathom-analytics",
            commands: &["list-sites", "create-site", "delete-site", "open-dashboard"],
        },
        "papersize" => Port {
            id: "com.tezbar.native.papersize",
            commands: &["papersize"],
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
            if self.0 == "railway" {
                tray::start::<LastDeploy>(ctx)?;
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "railway" => tray::activate::<LastDeploy>(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "railway" => tray::event::<LastDeploy>(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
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
            let result = match self.0 {
                "better-uptime" => better_uptime::handle(ctx, command, op, payload, state).await,
                "monitor-mate" => monitor_mate::handle(ctx, command, op, payload, state).await,
                "railway" => railway::handle(ctx, command, op, payload, state).await,
                "abstract-api" => abstract_api::handle(ctx, command, op, payload, state).await,
                "minion-ipsum" => minion_ipsum::handle(ctx, command, op, payload, state).await,
                "james-webb-space-telescope" => james_webb_space_telescope::handle(ctx, command, op, payload, state).await,
                "metabase" => metabase::handle(ctx, command, op, payload, state).await,
                "firebase-import-export" => firebase_import_export::handle(ctx, command, op, payload, state).await,
                "sec-filings-search" => sec_filings_search::handle(ctx, command, op, payload, state).await,
                "fathom-analytics" => fathom_analytics::handle(ctx, command, op, payload, state).await,
                "papersize" => papersize::handle(ctx, command, op, payload, state).await,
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
