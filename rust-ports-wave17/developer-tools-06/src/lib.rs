mod blockchain_explorer_search;
mod fibonacci_sequence;
mod google_cloud_run;
mod kit;
mod kubernetes;
mod osint_web_check;
mod places;
mod process;
mod xcode_cloud;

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
        "kubernetes" => Port {
            id: "com.tezbar.native.kubernetes",
            commands: &["get-pods", "get-deployments", "get-statefulsets", "get-nodes", "get-daemonsets", "get-services", "get-configmaps", "get-endpoints", "get-namespaces", "get-persistentvolumes", "get-persistentvolumeclaims", "get-events", "get-limitranges", "get-podtemplates", "get-replicationcontrollers", "get-resourcequotas", "get-replicasets"],
        },
        "osint-web-check" => Port {
            id: "com.tezbar.native.osint-web-check",
            commands: &["osint-web-check"],
        },
        "blockchain-explorer-search" => Port {
            id: "com.tezbar.native.blockchain-explorer-search",
            commands: &["search", "list-explorers"],
        },
        "google-cloud-run" => Port {
            id: "com.tezbar.native.google-cloud-run",
            commands: &["index"],
        },
        "xcode-cloud" => Port {
            id: "com.tezbar.native.xcode-cloud",
            commands: &["builds.command", "start-build.command"],
        },
        "fibonacci-sequence" => Port {
            id: "com.tezbar.native.fibonacci-sequence",
            commands: &["index"],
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
                "kubernetes" => kubernetes::handle(ctx, command, op, payload, state).await,
                "osint-web-check" => osint_web_check::handle(ctx, command, op, payload, state).await,
                "blockchain-explorer-search" => blockchain_explorer_search::handle(ctx, command, op, payload, state).await,
                "google-cloud-run" => google_cloud_run::handle(ctx, command, op, payload, state).await,
                "xcode-cloud" => xcode_cloud::handle(ctx, command, op, payload, state).await,
                "fibonacci-sequence" => fibonacci_sequence::handle(ctx, command, op, payload, state).await,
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
