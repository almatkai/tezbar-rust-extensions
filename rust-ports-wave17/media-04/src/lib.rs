mod cloud_cli_login_statuses;
mod cloudinary;
mod files;
mod kit;
mod rain_radars;
mod raycast_sink;
mod real_debrid_manager;
mod redirect_trace;
mod replicate;
mod torr_manager;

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
        "real-debrid-manager" => Port {
            id: "com.tezbar.native.real-debrid-manager",
            commands: &["new-download", "new-download-from-clipboard", "downloads", "torrents", "account-info"],
        },
        "torr-manager" => Port {
            id: "com.tezbar.native.torr-manager",
            commands: &["list", "upload", "jackett-parser", "test-connection"],
        },
        "replicate" => Port {
            id: "com.tezbar.native.replicate",
            commands: &["replicate"],
        },
        "raycast-sink" => Port {
            id: "com.tezbar.native.raycast-sink",
            commands: &["listLink", "createLink"],
        },
        "redirect-trace" => Port {
            id: "com.tezbar.native.redirect-trace",
            commands: &["trace-redirects"],
        },
        "cloud-cli-login-statuses" => Port {
            id: "com.tezbar.native.cloud-cli-login-statuses",
            commands: &["check-cloud-cli-login-statuses"],
        },
        "cloudinary" => Port {
            id: "com.tezbar.native.cloudinary",
            commands: &["search", "upload-clipboard", "upload-url"],
        },
        "rain-radars" => Port {
            id: "com.tezbar.native.rain-radars",
            commands: &["search-rain-radars"],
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
                "real-debrid-manager" => real_debrid_manager::handle(ctx, command, op, payload, state).await,
                "torr-manager" => torr_manager::handle(ctx, command, op, payload, state).await,
                "replicate" => replicate::handle(ctx, command, op, payload, state).await,
                "raycast-sink" => raycast_sink::handle(ctx, command, op, payload, state).await,
                "redirect-trace" => redirect_trace::handle(ctx, command, op, payload, state).await,
                "cloud-cli-login-statuses" => cloud_cli_login_statuses::handle(ctx, command, op, payload, state).await,
                "cloudinary" => cloudinary::handle(ctx, command, op, payload, state).await,
                "rain-radars" => rain_radars::handle(ctx, command, op, payload, state).await,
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
