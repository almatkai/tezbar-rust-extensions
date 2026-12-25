mod cider;
mod sonarr;
mod govee;
mod hyper_focus;
mod prism_launcher;
mod nippon_colors;
mod cache;
// Test builds start nothing, so they need it only for its own tests.
#[cfg(all(windows, any(test, not(feature = "fixture-network"))))]
#[cfg_attr(feature = "fixture-network", allow(dead_code))]
mod detached;
mod kit;
mod pictures;
mod secrets;
mod tray;

use govee::Lights;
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
        "cider" => Port {
            id: "com.tezbar.native.cider",
            commands: &["now-playing", "next-track", "previous-track", "adjust-volume", "toggle-autoplay", "add-to-library", "favorite-track", "play-pause", "seek", "stop-playback", "show-queue", "synced-lyrics"],
        },
        "sonarr" => Port {
            id: "com.tezbar.native.sonarr",
            commands: &["index", "search-series", "series-library", "download-queue", "history", "blocklist", "missing-episodes", "unmonitored-series", "instance-status"],
        },
        "govee" => Port {
            id: "com.tezbar.native.govee",
            commands: &["control-govee-lights", "govee-menu-bar"],
        },
        "hyper-focus" => Port {
            id: "com.tezbar.native.hyper-focus",
            // The service it controls exists only for macOS.
            commands: if cfg!(target_os = "macos") { &["index"] } else { &[] },
        },
        "prism-launcher" => Port {
            id: "com.tezbar.native.prism-launcher",
            commands: &["index", "join-server", "favorite-servers", "minecraft-screenshots"],
        },
        "nippon-colors" => Port {
            id: "com.tezbar.native.nippon-colors",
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

    fn initialize<'a>(&'a self, ctx: &'a ExtensionContext) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if self.0 == "govee" {
                tray::start::<Lights>(ctx)?;
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "govee" => tray::activate::<Lights>(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "govee" => tray::event::<Lights>(ctx, params).await,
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
                "cider" => cider::handle(ctx, command, op, payload, state).await,
                "sonarr" => sonarr::handle(ctx, command, op, payload, state).await,
                "govee" => govee::handle(ctx, command, op, payload, state).await,
                "hyper-focus" => hyper_focus::handle(ctx, command, op, payload, state).await,
                "prism-launcher" => prism_launcher::handle(ctx, command, op, payload, state).await,
                "nippon-colors" => nippon_colors::handle(ctx, command, op, payload, state).await,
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
