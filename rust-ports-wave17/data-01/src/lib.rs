mod pokedex;
mod google_books;
mod workouts;
mod ethereum_utils;
mod proton_version;
mod obs_control;
mod monkeytype;
mod git_branch_name_generator;
mod stoicquotes;
mod say_no_to_notch;
mod duckduckgo_email;
mod cache;
mod files;
mod kit;
mod oauth;
mod secrets;
mod tokens;
mod tray;

use serde_json::{json, Value};
use tezbar_port_kit::reply;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use workouts::Totals;

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "pokedex" => Port {
            id: "com.tezbar.native.pokedex",
            commands: &["pokemon", "regional_pokedex", "type_chart", "weakness", "ability", "nature", "move", "item"],
        },
        "google-books" => Port {
            id: "com.tezbar.native.google-books",
            commands: &["index"],
        },
        "workouts" => Port {
            id: "com.tezbar.native.workouts",
            commands: &["workouts", "createActivity", "leaderboard", "routes", "menubar-totals", "calculator"],
        },
        "ethereum-utils" => Port {
            id: "com.tezbar.native.ethereum-utils",
            commands: &["convert-decimals", "checksum-address", "search-chains", "decode-function-signature", "decode-event-topic", "decode-abi", "encode-abi", "resolve-name", "etherscan"],
        },
        "proton-version" => Port {
            id: "com.tezbar.native.proton-version",
            commands: &["proton-version", "proton-version-beta", "proton-version-bridge"],
        },
        "obs-control" => Port {
            id: "com.tezbar.native.obs-control",
            commands: &["set-scene", "toggle-stream", "start-stream", "stop-stream", "toggle-virtual-cam", "start-virtual-cam", "stop-virtual-cam", "toggle-recording", "start-recording", "stop-recording", "toggle-pause-recording", "pause-recording", "resume-recording", "toggle-studio-mode", "toggle-scene-items", "toggle-replay-buffer", "start-replay-buffer", "stop-replay-buffer"],
        },
        "monkeytype" => Port {
            id: "com.tezbar.native.monkeytype",
            commands: &["index"],
        },
        "git-branch-name-generator" => Port {
            id: "com.tezbar.native.git-branch-name-generator",
            commands: &["index"],
        },
        "stoicquotes" => Port {
            id: "com.tezbar.native.stoicquotes",
            commands: &["index"],
        },
        "say-no-to-notch" => Port {
            id: "com.tezbar.native.say-no-to-notch",
            commands: &["toggle", "disable", "enable"],
        },
        "duckduckgo-email" => Port {
            id: "com.tezbar.native.duckduckgo-email",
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
            "google-books" | "pokedex" => "0.1.1",
            _ => env!("CARGO_PKG_VERSION"),
        }
    }

    fn commands(&self) -> &'static [&'static str] {
        self.1.commands
    }

    fn initialize<'a>(&'a self, ctx: &'a ExtensionContext) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if self.0 == "workouts" {
                tray::start::<Totals>(ctx)?;
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "workouts" => tray::activate::<Totals>(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "workouts" => tray::event::<Totals>(ctx, params).await,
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
                "pokedex" => pokedex::handle(ctx, command, op, payload, state).await,
                "google-books" => google_books::handle(ctx, command, op, payload, state).await,
                "workouts" => workouts::handle(ctx, command, op, payload, state).await,
                "ethereum-utils" => ethereum_utils::handle(ctx, command, op, payload, state).await,
                "proton-version" => proton_version::handle(ctx, command, op, payload, state).await,
                "obs-control" => obs_control::handle(ctx, command, op, payload, state).await,
                "monkeytype" => monkeytype::handle(ctx, command, op, payload, state).await,
                "git-branch-name-generator" => git_branch_name_generator::handle(ctx, command, op, payload, state).await,
                "stoicquotes" => stoicquotes::handle(ctx, command, op, payload, state).await,
                "say-no-to-notch" => say_no_to_notch::handle(ctx, command, op, payload, state).await,
                "duckduckgo-email" => duckduckgo_email::handle(ctx, command, op, payload, state).await,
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
