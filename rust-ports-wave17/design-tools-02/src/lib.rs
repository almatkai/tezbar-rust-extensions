mod wordpress_icon_finder;
mod remix_icon;
mod hugeicons_ui;
mod pinch_svg;
mod wp_cli_command_explorer;
mod speedcubing;
mod lotus_mtg_companion;
mod thingiverse;
mod sitespeakai;
mod risk_reward_calculator;

mod files;
mod kit;
mod number;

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
        "wordpress-icon-finder" => Port {
            id: "com.tezbar.native.wordpress-icon-finder",
            commands: &["index"],
        },
        "remix-icon" => Port {
            id: "com.tezbar.native.remix-icon",
            commands: &["search"],
        },
        "hugeicons-ui" => Port {
            id: "com.tezbar.native.hugeicons-ui",
            commands: &["browse-hugeicons", "bookmarks", "preferences", "create-folder"],
        },
        "pinch-svg" => Port {
            id: "com.tezbar.native.pinch-svg",
            commands: &["grid", "custom-rectangle"],
        },
        "wp-cli-command-explorer" => Port {
            id: "com.tezbar.native.wp-cli-command-explorer",
            commands: &["wpcli"],
        },
        "speedcubing" => Port {
            id: "com.tezbar.native.speedcubing",
            commands: &["four-look-last-layer", "orientation-of-the-last-layer", "permutation-of-the-last-layer", "notation"],
        },
        "lotus-mtg-companion" => Port {
            id: "com.tezbar.native.lotus-mtg-companion",
            commands: &["searchCards", "viewRandomCard", "searchSets"],
        },
        "thingiverse" => Port {
            id: "com.tezbar.native.thingiverse",
            commands: &["search-things"],
        },
        "sitespeakai" => Port {
            id: "com.tezbar.native.sitespeakai",
            commands: &["query"],
        },
        "risk-reward-calculator" => Port {
            id: "com.tezbar.native.risk-reward-calculator",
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
                "wordpress-icon-finder" => wordpress_icon_finder::handle(ctx, command, op, payload, state).await,
                "remix-icon" => remix_icon::handle(ctx, command, op, payload, state).await,
                "hugeicons-ui" => hugeicons_ui::handle(ctx, command, op, payload, state).await,
                "pinch-svg" => pinch_svg::handle(ctx, command, op, payload, state).await,
                "wp-cli-command-explorer" => wp_cli_command_explorer::handle(ctx, command, op, payload, state).await,
                "speedcubing" => speedcubing::handle(ctx, command, op, payload, state).await,
                "lotus-mtg-companion" => lotus_mtg_companion::handle(ctx, command, op, payload, state).await,
                "thingiverse" => thingiverse::handle(ctx, command, op, payload, state).await,
                "sitespeakai" => sitespeakai::handle(ctx, command, op, payload, state).await,
                "risk-reward-calculator" => risk_reward_calculator::handle(ctx, command, op, payload, state).await,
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
