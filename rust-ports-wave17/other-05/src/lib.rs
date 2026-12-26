mod kit;
mod secrets;
mod tray;

mod dropstab;
mod zerion;
mod coin_caster;
mod bookstack;
mod yomicast;
mod ricescore;
mod clipyai;
mod svg_studio;
mod swiss_ov;
mod klu_ai;
mod mempool;
mod ios_resolution;
mod china_ip_address;

use serde_json::{json, Value};
use tezbar_port_kit::reply;
use zerion::WalletMenu;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "dropstab" => Port {
            id: "com.tezbar.native.dropstab",
            commands: &["search-crypto", "search-wallet", "gas-tracker", "macro-view", "gainers-and-losers", "exchange-search"],
        },
        "zerion" => Port {
            id: "com.tezbar.native.zerion",
            commands: &["my-wallets", "address-info", "find-token-or-address", "menu-bar-wallet", "collection", "favorites", "top-gainers", "top-losers", "market", "top-movers", "trending-tokens", "stocks", "perps"],
        },
        "coin-caster" => Port {
            id: "com.tezbar.native.coin-caster",
            commands: &["token-prices"],
        },
        "bookstack" => Port {
            id: "com.tezbar.native.bookstack",
            commands: &["search-command", "show-all-books", "show-all-shelves"],
        },
        "yomicast" => Port {
            id: "com.tezbar.native.yomicast",
            commands: &["translate", "update-dictionary"],
        },
        "ricescore" => Port {
            id: "com.tezbar.native.ricescore",
            commands: &["index"],
        },
        "clipyai" => Port {
            id: "com.tezbar.native.clipyai",
            commands: &["clipyai"],
        },
        "svg-studio" => Port {
            id: "com.tezbar.native.svg-studio",
            commands: &["index"],
        },
        "swiss-ov" => Port {
            id: "com.tezbar.native.swiss-ov",
            commands: &["search-connection", "connection-history"],
        },
        "klu-ai" => Port {
            id: "com.tezbar.native.klu-ai",
            commands: &["search-actions", "send-prompt"],
        },
        "mempool" => Port {
            id: "com.tezbar.native.mempool",
            commands: &["index"],
        },
        "ios-resolution" => Port {
            id: "com.tezbar.native.ios-resolution",
            commands: &["list-all-devices"],
        },
        "china-ip-address" => Port {
            id: "com.tezbar.native.china-ip-address",
            commands: &["ip"],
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
            if self.0 == "zerion" {
                tray::start::<WalletMenu>(ctx)?;
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "zerion" => tray::activate::<WalletMenu>(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "zerion" => tray::event::<WalletMenu>(ctx, params).await,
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
                "dropstab" => dropstab::handle(ctx, command, op, payload, state).await,
                "zerion" => zerion::handle(ctx, command, op, payload, state).await,
                "coin-caster" => coin_caster::handle(ctx, command, op, payload, state).await,
                "bookstack" => bookstack::handle(ctx, command, op, payload, state).await,
                "yomicast" => yomicast::handle(ctx, command, op, payload, state).await,
                "ricescore" => ricescore::handle(ctx, command, op, payload, state).await,
                "clipyai" => clipyai::handle(ctx, command, op, payload, state).await,
                "svg-studio" => svg_studio::handle(ctx, command, op, payload, state).await,
                "swiss-ov" => swiss_ov::handle(ctx, command, op, payload, state).await,
                "klu-ai" => klu_ai::handle(ctx, command, op, payload, state).await,
                "mempool" => mempool::handle(ctx, command, op, payload, state).await,
                "ios-resolution" => ios_resolution::handle(ctx, command, op, payload, state).await,
                "china-ip-address" => china_ip_address::handle(ctx, command, op, payload, state).await,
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
