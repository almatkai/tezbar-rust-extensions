#[cfg(windows)]
mod detached;
mod app_icon_generator;
// Everything exists for Windows only.
#[cfg(windows)]
mod everything_search;
mod get_favicon;
mod localsend;
mod shared;
mod video_converter;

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
        #[cfg(windows)]
        "everything-search" => Port {
            id: "com.tezbar.native.everything-search",
            commands: &["search-everything", "evy"],
        },
        "video-converter" => Port {
            id: "com.tezbar.native.video-converter",
            commands: &["convert-video", "quick-convert"],
        },
        "localsend" => Port {
            id: "com.tezbar.native.localsend",
            commands: &["send", "discover-devices", "send-files", "send-media", "send-text", "send-clipboard", "send-folder", "receive", "localsend-status"],
        },
        "app-icon-generator" => Port {
            id: "com.tezbar.native.app-icon-generator",
            commands: &["index"],
        },
        "get-favicon" => Port {
            id: "com.tezbar.native.get-favicon",
            commands: &["copy", "copy-url", "download"],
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
                #[cfg(windows)]
                "everything-search" => everything_search::handle(ctx, command, op, payload, state).await,
                "video-converter" => video_converter::handle(ctx, command, op, payload, state).await,
                "localsend" => localsend::handle(ctx, command, op, payload, state).await,
                "app-icon-generator" => app_icon_generator::handle(ctx, command, op, payload, state).await,
                "get-favicon" => get_favicon::handle(ctx, command, op, payload, state).await,
                _ => Err("Unknown extension".into()),
            };
            reply::settle(before, state, result)
        })
    }

    fn initialize<'a>(&'a self, ctx: &'a ExtensionContext) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if self.0 == "localsend" {
                localsend::initialize(ctx);
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, _ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "localsend" => localsend::background_activate(params),
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "localsend" => localsend::background_event(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }
}

pub async fn run(slug: &'static str) -> Result<(), String> {
    let port = port(slug).ok_or("Unknown extension")?;
    sdk::serve(Adapter(slug, port)).await
}
