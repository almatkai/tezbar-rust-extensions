mod art;
mod clock;
mod evil_insult;
mod findnearby;
mod hidden_icons;
mod ipa_translator;
mod jokes;
mod nhl;
mod perchance_generator;
mod random;
mod shared;
mod simon;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod snapzy;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod thock;
mod tray;
mod twitch_chat;
mod virtual_pet;
mod wordle;

use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tezbar_port_kit::reply;
use virtual_pet::MenuBar;

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

/// The commands of programs that exist only on macOS.
const fn mac_only(commands: &'static [&'static str]) -> &'static [&'static str] {
    if cfg!(target_os = "macos") { commands } else { &[] }
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "wordle" => Port {
            id: "com.tezbar.native.wordle",
            commands: &["play_en-US", "play_de-DE", "show_history"],
        },
        "ipa-translator" => Port {
            id: "com.tezbar.native.ipa-translator",
            commands: &["english-to-ipa", "danish-to-ipa", "swedish-to-ipa", "czech-to-ipa"],
        },
        "simon" => Port {
            id: "com.tezbar.native.simon",
            commands: &["index"],
        },
        "virtual-pet" => Port {
            id: "com.tezbar.native.virtual-pet",
            commands: &["index", "menu-bar"],
        },
        "hidden-icons" => Port {
            id: "com.tezbar.native.hidden-icons",
            commands: &["find-hidden-icon"],
        },
        "findnearby" => Port {
            id: "com.tezbar.native.findnearby",
            commands: &["index"],
        },
        "nhl" => Port {
            id: "com.tezbar.native.nhl",
            commands: &["nhlScores", "nhlStandings", "searchPlayers"],
        },
        "evil-insult" => Port {
            id: "com.tezbar.native.evil-insult",
            commands: &["generate-evil-insult"],
        },
        "jokes" => Port {
            id: "com.tezbar.native.jokes",
            commands: &["get-jokes"],
        },
        "perchance-generator" => Port {
            id: "com.tezbar.native.perchance-generator",
            commands: &["index"],
        },
        "snapzy" => Port {
            id: "com.tezbar.native.snapzy",
            commands: mac_only(&["capture-fullscreen", "capture-area", "capture-application", "capture-active-window", "capture-area-annotate", "capture-scrolling", "capture-ocr", "capture-object-cutout", "record-screen", "record-application", "open-annotate", "open-video-editor", "open-cloud-uploads", "open-capture-history", "show-shortcuts", "open-settings"]),
        },
        "thock" => Port {
            id: "com.tezbar.native.thock",
            commands: mac_only(&["toggleThock", "switchKey"]),
        },
        "twitch-chat" => Port {
            id: "com.tezbar.native.twitch-chat",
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
            if self.0 == "virtual-pet" {
                tray::start::<MenuBar>(ctx)?;
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "virtual-pet" => tray::activate::<MenuBar>(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "virtual-pet" => tray::event::<MenuBar>(ctx, params).await,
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
                "wordle" => wordle::handle(ctx, command, op, payload, state).await,
                "ipa-translator" => ipa_translator::handle(ctx, command, op, payload, state).await,
                "simon" => simon::handle(ctx, command, op, payload, state).await,
                "virtual-pet" => virtual_pet::handle(ctx, command, op, payload, state).await,
                "hidden-icons" => hidden_icons::handle(ctx, command, op, payload, state).await,
                "findnearby" => findnearby::handle(ctx, command, op, payload, state).await,
                "nhl" => nhl::handle(ctx, command, op, payload, state).await,
                "evil-insult" => evil_insult::handle(ctx, command, op, payload, state).await,
                "jokes" => jokes::handle(ctx, command, op, payload, state).await,
                "perchance-generator" => perchance_generator::handle(ctx, command, op, payload, state).await,
                "snapzy" => snapzy::handle(ctx, command, op, payload, state).await,
                "thock" => thock::handle(ctx, command, op, payload, state).await,
                "twitch-chat" => twitch_chat::handle(ctx, command, op, payload, state).await,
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
