mod files;
mod joined;
mod kit;
mod secrets;

mod palette_colors;
mod iconpark;
mod avatar;
mod trakt_manager;
mod paper;
mod ssh_tunnel_manager;
mod vueuse_functions;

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
        "palette-colors" => Port {
            id: "com.tezbar.native.palette-colors",
            commands: &["save-color-palette", "manage-color-palettes", "import-color-palette", "create-colors-with-ai"],
        },
        "iconpark" => Port {
            id: "com.tezbar.native.iconpark",
            commands: &["search-icons"],
        },
        "avatar" => Port {
            id: "com.tezbar.native.avatar",
            commands: &["generate-avatar"],
        },
        "trakt-manager" => Port {
            id: "com.tezbar.native.trakt-manager",
            commands: &["search-media", "movies", "shows", "episodes", "watchlist", "up-next", "lists", "dropped-shows", "calendar", "history", "discover", "search-people", "recommendations"],
        },
        "paper" => Port {
            id: "com.tezbar.native.paper",
            commands: &["index", "create-paper"],
        },
        "ssh-tunnel-manager" => Port {
            id: "com.tezbar.native.ssh-tunnel-manager",
            commands: &["index"],
        },
        "vueuse-functions" => Port {
            id: "com.tezbar.native.vueuse-functions",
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
                "palette-colors" => palette_colors::handle(ctx, command, op, payload, state).await,
                "iconpark" => iconpark::handle(ctx, command, op, payload, state).await,
                "avatar" => avatar::handle(ctx, command, op, payload, state).await,
                "trakt-manager" => trakt_manager::handle(ctx, command, op, payload, state).await,
                "paper" => paper::handle(ctx, command, op, payload, state).await,
                "ssh-tunnel-manager" => ssh_tunnel_manager::handle(ctx, command, op, payload, state).await,
                "vueuse-functions" => vueuse_functions::handle(ctx, command, op, payload, state).await,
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
