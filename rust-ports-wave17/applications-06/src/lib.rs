mod ai;
mod bark;
mod commit_message_formatter;
mod gradle_plugins;
mod groq;
mod groq_tools;
mod job;
mod kit;
mod safe_secret;
mod secrets;
mod shakespearify;
mod synology_download_station;
mod text_enhance;
mod twingate;
mod universities;
mod update_clash_subscription;
mod uptime_robot;

use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tezbar_port_kit::reply;

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "bark" => Port {
            id: "com.tezbar.native.bark",
            commands: &["send-message-to-bark", "quick-send-message-to-bark"],
        },
        "uptime-robot" => Port {
            id: "com.tezbar.native.uptime-robot",
            commands: &["account-details", "monitors"],
        },
        "synology-download-station" => Port {
            id: "com.tezbar.native.synology-download-station",
            commands: &["list-tasks", "add-task"],
        },
        "gradle-plugins" => Port {
            id: "com.tezbar.native.gradle-plugins",
            commands: &["index"],
        },
        "update-clash-subscription" => Port {
            id: "com.tezbar.native.update-clash-subscription",
            commands: &["index"],
        },
        "twingate" => Port {
            id: "com.tezbar.native.twingate",
            commands: &["search-resources", "recent-resources"],
        },
        "text-enhance" => Port {
            id: "com.tezbar.native.text-enhance",
            commands: &["index", "history"],
        },
        "groq-tools" => Port {
            id: "com.tezbar.native.groq-tools",
            commands: &["format-groq", "format-groq-from-clipboard", "format-groq-in-place"],
        },
        "safe-secret" => Port {
            id: "com.tezbar.native.safe-secret",
            commands: &["share-a-secret"],
        },
        "shakespearify" => Port {
            id: "com.tezbar.native.shakespearify",
            commands: &["index", "history"],
        },
        "universities" => Port {
            id: "com.tezbar.native.universities",
            commands: &["index"],
        },
        "commit-message-formatter" => Port {
            id: "com.tezbar.native.commit-message-formatter",
            commands: &["search-commit-type", "generate-commit-message"],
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
                "bark" => bark::handle(ctx, command, op, payload, state).await,
                "uptime-robot" => uptime_robot::handle(ctx, command, op, payload, state).await,
                "synology-download-station" => synology_download_station::handle(ctx, command, op, payload, state).await,
                "gradle-plugins" => gradle_plugins::handle(ctx, command, op, payload, state).await,
                "update-clash-subscription" => update_clash_subscription::handle(ctx, command, op, payload, state).await,
                "twingate" => twingate::handle(ctx, command, op, payload, state).await,
                "text-enhance" => text_enhance::handle(ctx, command, op, payload, state).await,
                "groq-tools" => groq_tools::handle(ctx, command, op, payload, state).await,
                "safe-secret" => safe_secret::handle(ctx, command, op, payload, state).await,
                "shakespearify" => shakespearify::handle(ctx, command, op, payload, state).await,
                "universities" => universities::handle(ctx, command, op, payload, state).await,
                "commit-message-formatter" => commit_message_formatter::handle(ctx, command, op, payload, state).await,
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
