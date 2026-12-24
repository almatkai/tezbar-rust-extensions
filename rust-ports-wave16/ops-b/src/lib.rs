mod api;
mod html;
mod kit;
mod secret;

mod sentry;
mod grafana;
mod circle_ci;
mod opsgenie;
mod pagerduty;
mod jenkins;
mod new_relic;
mod bitrise;
mod uptime_kuma;
mod web_audit;
mod pagespeed;
mod dig;
mod redis;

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
        "sentry" => Port {
            id: "com.tezbar.native.sentry",
            commands: &["index", "releases"],
        },
        "grafana" => Port {
            id: "com.tezbar.native.grafana",
            commands: &["searchDashboards", "searchAnnotations", "createAnnotation", "explore", "createSavedQuery", "listSavedQueries", "pages"],
        },
        "circle-ci" => Port {
            id: "com.tezbar.native.circle-ci",
            commands: &["command-project-search"],
        },
        "opsgenie" => Port {
            id: "com.tezbar.native.opsgenie",
            commands: &["alerts", "incidents"],
        },
        "pagerduty" => Port {
            id: "com.tezbar.native.pagerduty",
            commands: &["index", "my-incidents", "oncall-shifts"],
        },
        "jenkins" => Port {
            id: "com.tezbar.native.jenkins",
            commands: &["jenkins"],
        },
        "new-relic" => Port {
            id: "com.tezbar.native.new-relic",
            commands: &["index"],
        },
        "bitrise" => Port {
            id: "com.tezbar.native.bitrise",
            commands: &["builds", "apps", "start-build", "steps"],
        },
        "uptime-kuma" => Port {
            id: "com.tezbar.native.uptime-kuma",
            commands: &["index"],
        },
        "web-audit" => Port {
            id: "com.tezbar.native.web-audit",
            commands: &["analyze", "info"],
        },
        "pagespeed" => Port {
            id: "com.tezbar.native.pagespeed",
            commands: &["form", "pagespeed"],
        },
        "dig" => Port {
            id: "com.tezbar.native.dig",
            commands: &["index"],
        },
        "redis" => Port {
            id: "com.tezbar.native.redis",
            commands: &["index", "run-command"],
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
                "sentry" => sentry::handle(ctx, command, op, payload, state).await,
                "grafana" => grafana::handle(ctx, command, op, payload, state).await,
                "circle-ci" => circle_ci::handle(ctx, command, op, payload, state).await,
                "opsgenie" => opsgenie::handle(ctx, command, op, payload, state).await,
                "pagerduty" => pagerduty::handle(ctx, command, op, payload, state).await,
                "jenkins" => jenkins::handle(ctx, command, op, payload, state).await,
                "new-relic" => new_relic::handle(ctx, command, op, payload, state).await,
                "bitrise" => bitrise::handle(ctx, command, op, payload, state).await,
                "uptime-kuma" => uptime_kuma::handle(ctx, command, op, payload, state).await,
                "web-audit" => web_audit::handle(ctx, command, op, payload, state).await,
                "pagespeed" => pagespeed::handle(ctx, command, op, payload, state).await,
                "dig" => dig::handle(ctx, command, op, payload, state).await,
                "redis" => redis::handle(ctx, command, op, payload, state).await,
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
