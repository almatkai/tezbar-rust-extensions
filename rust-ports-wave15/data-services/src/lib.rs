mod kit;
mod secrets;
mod posthog;
mod one_dollar_stats;
mod status_nerd;
mod opensearch;
mod edgestore_raycast;
mod awx_deploy;
mod launchdarkly;
mod pdsls;
mod integrations_sh;
mod phaseo;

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
        "posthog" => Port {
            id: "com.tezbar.native.posthog",
            commands: &["feature-flags", "cohorts", "dashboards", "persons", "projects"],
        },
        "one-dollar-stats" => Port {
            id: "com.tezbar.native.one-dollar-stats",
            commands: &["search-websites"],
        },
        "status-nerd" => Port {
            id: "com.tezbar.native.status-nerd",
            commands: &["set-status", "select-status", "random-status", "clear-status", "meeting-status"],
        },
        "opensearch" => Port {
            id: "com.tezbar.native.opensearch",
            commands: &["console", "api-explorer", "command-palette", "search", "query-history", "manage-connections"],
        },
        "edgestore-raycast" => Port {
            id: "com.tezbar.native.edgestore-raycast",
            commands: &["setup-bucket", "upload-files", "manage-buckets"],
        },
        "awx-deploy" => Port {
            id: "com.tezbar.native.awx-deploy",
            commands: &["search-templates", "favorite-templates", "running-jobs", "workflow-history"],
        },
        "launchdarkly" => Port {
            id: "com.tezbar.native.launchdarkly",
            commands: &["list-feature-flags", "recent-changes"],
        },
        "pdsls" => Port {
            id: "com.tezbar.native.pdsls",
            commands: &["search-users", "resolve-identity", "plc-operation-log", "view-lexicon"],
        },
        "integrations-sh" => Port {
            id: "com.tezbar.native.integrations-sh",
            commands: &["search-integrations", "inspect-domain"],
        },
        "phaseo" => Port {
            id: "com.tezbar.native.phaseo",
            commands: &["models"],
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
                "posthog" => posthog::handle(ctx, command, op, payload, state).await,
                "one-dollar-stats" => one_dollar_stats::handle(ctx, command, op, payload, state).await,
                "status-nerd" => status_nerd::handle(ctx, command, op, payload, state).await,
                "opensearch" => opensearch::handle(ctx, command, op, payload, state).await,
                "edgestore-raycast" => edgestore_raycast::handle(ctx, command, op, payload, state).await,
                "awx-deploy" => awx_deploy::handle(ctx, command, op, payload, state).await,
                "launchdarkly" => launchdarkly::handle(ctx, command, op, payload, state).await,
                "pdsls" => pdsls::handle(ctx, command, op, payload, state).await,
                "integrations-sh" => integrations_sh::handle(ctx, command, op, payload, state).await,
                "phaseo" => phaseo::handle(ctx, command, op, payload, state).await,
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
