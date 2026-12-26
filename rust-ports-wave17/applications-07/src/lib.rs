mod bird;
mod color;
mod contentful;
mod hue_bridge;
mod job;
mod kit;
mod leafcast;
mod mdns;
mod multiviewer;
mod openhue;
mod pretty_pr_link;
mod program;
mod purpleair;
mod secrets;
mod tab;
mod ugly_face;
mod v2raya_control;
#[cfg(windows)]
mod windows_screenshot;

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
        "leafcast" => Port {
            id: "com.tezbar.native.leafcast",
            commands: &["pair-device", "control-lights", "identify", "toggle-power", "next-effect", "previous-effect", "brightness-up", "brightness-down"],
        },
        "openhue" => Port {
            id: "com.tezbar.native.openhue",
            commands: &["lights", "rooms", "scenes", "setup"],
        },
        "multiviewer" => Port {
            id: "com.tezbar.native.multiviewer",
            commands: &["start-stop", "manage-players"],
        },
        "v2raya-control" => Port {
            id: "com.tezbar.native.v2raya-control",
            commands: &["toggle", "status"],
        },
        "contentful" => Port {
            id: "com.tezbar.native.contentful",
            commands: &["search", "search-assets", "search-users"],
        },
        // It takes pictures with the means of Windows and reads text with the engine of Windows.
        "windows-screenshot" => Port {
            id: "com.tezbar.native.windows-screenshot",
            commands: if cfg!(windows) { &["capture-screen", "capture-window", "capture-region", "extract-text"] } else { &[] },
        },
        "bird" => Port {
            id: "com.tezbar.native.bird",
            commands: &["bookmarks", "likes", "whoami", "check"],
        },
        "purpleair" => Port {
            id: "com.tezbar.native.purpleair",
            commands: &["index"],
        },
        "ugly-face" => Port {
            id: "com.tezbar.native.ugly-face",
            commands: &["index"],
        },
        "pretty-pr-link" => Port {
            id: "com.tezbar.native.pretty-pr-link",
            commands: &["copy-formatted-link", "copy-formatted-urgent-link"],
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
                "leafcast" => leafcast::handle(ctx, command, op, payload, state).await,
                "openhue" => openhue::handle(ctx, command, op, payload, state).await,
                "multiviewer" => multiviewer::handle(ctx, command, op, payload, state).await,
                "v2raya-control" => v2raya_control::handle(ctx, command, op, payload, state).await,
                "contentful" => contentful::handle(ctx, command, op, payload, state).await,
                #[cfg(windows)]
                "windows-screenshot" => windows_screenshot::handle(ctx, command, op, payload, state).await,
                "bird" => bird::handle(ctx, command, op, payload, state).await,
                "purpleair" => purpleair::handle(ctx, command, op, payload, state).await,
                "ugly-face" => ugly_face::handle(ctx, command, op, payload, state).await,
                "pretty-pr-link" => pretty_pr_link::handle(ctx, command, op, payload, state).await,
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
