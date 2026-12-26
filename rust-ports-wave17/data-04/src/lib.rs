mod devpod;
mod foodle_recipes;
mod input;
mod kit;
mod laravel_shift;
mod lipsum;
mod logtail;
mod privatebin;
mod raycast_diki;
mod rocket_chat;
mod secrets;
mod server;
mod shell;
mod tiktoken;
mod ultrahuman;
mod unogs;
mod uploaderx;
mod wrap_unwrap;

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
        "lipsum" => Port {
            id: "com.tezbar.native.lipsum",
            commands: &["generate-dummy-text"],
        },
        "tiktoken" => Port {
            id: "com.tezbar.native.tiktoken",
            commands: &["encode", "decode"],
        },
        "wrap-unwrap" => Port {
            id: "com.tezbar.native.wrap-unwrap",
            commands: &["wrap-text", "unwrap-text"],
        },
        "privatebin" => Port {
            id: "com.tezbar.native.privatebin",
            commands: &["create"],
        },
        "ultrahuman" => Port {
            id: "com.tezbar.native.ultrahuman",
            commands: &["ultrahuman-summary", "ultrahuman-summary-yesterday", "ultrahuman-sleep"],
        },
        "laravel-shift" => Port {
            id: "com.tezbar.native.laravel-shift",
            commands: &["generate-shift"],
        },
        "uploaderx" => Port {
            id: "com.tezbar.native.uploaderx",
            commands: &["manage-cloud-providers", "upload-files", "recent-uploads", "upload-clipboard"],
        },
        "raycast-diki" => Port {
            id: "com.tezbar.native.raycast-diki",
            commands: &["index"],
        },
        "devpod" => Port {
            id: "com.tezbar.native.devpod",
            commands: &["workspaces-manage"],
        },
        "rocket-chat" => Port {
            id: "com.tezbar.native.rocket-chat",
            commands: &["search", "set-status"],
        },
        "unogs" => Port {
            id: "com.tezbar.native.unogs",
            commands: &["index"],
        },
        "logtail" => Port {
            id: "com.tezbar.native.logtail",
            commands: &["query-logs", "saved-queries", "add-metadata", "metadata"],
        },
        "foodle-recipes" => Port {
            id: "com.tezbar.native.foodle-recipes",
            commands: &["recipe-for", "recipe-with"],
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
                "lipsum" => lipsum::handle(ctx, command, op, payload, state).await,
                "tiktoken" => tiktoken::handle(ctx, command, op, payload, state).await,
                "wrap-unwrap" => wrap_unwrap::handle(ctx, command, op, payload, state).await,
                "privatebin" => privatebin::handle(ctx, command, op, payload, state).await,
                "ultrahuman" => ultrahuman::handle(ctx, command, op, payload, state).await,
                "laravel-shift" => laravel_shift::handle(ctx, command, op, payload, state).await,
                "uploaderx" => uploaderx::handle(ctx, command, op, payload, state).await,
                "raycast-diki" => raycast_diki::handle(ctx, command, op, payload, state).await,
                "devpod" => devpod::handle(ctx, command, op, payload, state).await,
                "rocket-chat" => rocket_chat::handle(ctx, command, op, payload, state).await,
                "unogs" => unogs::handle(ctx, command, op, payload, state).await,
                "logtail" => logtail::handle(ctx, command, op, payload, state).await,
                "foodle-recipes" => foodle_recipes::handle(ctx, command, op, payload, state).await,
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
