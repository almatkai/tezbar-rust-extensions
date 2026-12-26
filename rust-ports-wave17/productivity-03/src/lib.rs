//! Ten small tools behind one adapter; every binary serves one of them.
#[cfg(windows)]
mod detached;
#[cfg(feature = "fixture-network")]
mod fixture;
mod html;
mod launch;
mod link_bundles;
mod logitech_litra;
mod md_to_excel;
mod memo;
mod obs_clippings;
mod obsidian_link_opener;
mod paperless_ngx;
mod places;
mod secrets;
mod shared;
mod synonyms;
mod time;
#[cfg(windows)]
mod win;
#[cfg(windows)]
mod window_walker;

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
        "obs-clippings" => Port {
            id: "com.tezbar.native.obs-clippings",
            commands: &["index"],
        },
        "memo" => Port {
            id: "com.tezbar.native.memo",
            commands: &["index", "save_to_last"],
        },
        "paperless-ngx" => Port {
            id: "com.tezbar.native.paperless-ngx",
            commands: &["index", "documentForm"],
        },
        "window-walker" => Port {
            id: "com.tezbar.native.window-walker",
            commands: if cfg!(windows) { &["list-windows"] } else { &[] },
        },
        "link-bundles" => Port {
            id: "com.tezbar.native.link-bundles",
            commands: &["search-link-bundles", "create-link-bundle"],
        },
        "logitech-litra" => Port {
            id: "com.tezbar.native.logitech-litra",
            commands: &["manage-devices", "manage-temperature-presets", "manage-brightness-presets"],
        },
        "synonyms" => Port {
            id: "com.tezbar.native.synonyms",
            commands: &["find-synonyms"],
        },
        "obsidian-link-opener" => Port {
            id: "com.tezbar.native.obsidian-link-opener",
            commands: &["index", "select-vault", "refresh-index"],
        },
        "md-to-excel" => Port {
            id: "com.tezbar.native.md-to-excel",
            commands: &["md-to-excel"],
        },
        "time" => Port {
            id: "com.tezbar.native.time",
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
        match self.0 {
            "synonyms" => "0.1.1",
            _ => env!("CARGO_PKG_VERSION"),
        }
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
                "obs-clippings" => obs_clippings::handle(ctx, command, op, payload, state).await,
                "memo" => memo::handle(ctx, command, op, payload, state).await,
                "paperless-ngx" => paperless_ngx::handle(ctx, command, op, payload, state).await,
                #[cfg(windows)]
                "window-walker" => window_walker::handle(ctx, command, op, payload, state).await,
                "link-bundles" => link_bundles::handle(ctx, command, op, payload, state).await,
                "logitech-litra" => logitech_litra::handle(ctx, command, op, payload, state).await,
                "synonyms" => synonyms::handle(ctx, command, op, payload, state).await,
                "obsidian-link-opener" => obsidian_link_opener::handle(ctx, command, op, payload, state).await,
                "md-to-excel" => md_to_excel::handle(ctx, command, op, payload, state).await,
                "time" => time::handle(ctx, command, op, payload, state).await,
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
