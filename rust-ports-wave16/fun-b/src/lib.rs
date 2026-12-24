mod developer_excuse;
mod useless_facts;
mod truth_or_dare;
mod office_quotes;
mod is_it_toxic_to;
mod type_the_alphabet;
mod minecraft_crafting_recipes;
mod nfl_information;
mod social_network_trends;
mod crunchbase;
mod ingredients_lister;
mod ratio_calculator;
mod better_deal;

mod random;
mod shared;
mod tray;

use serde_json::{json, Value};
use social_network_trends::Trends;
use tezbar_port_kit::reply;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "developer-excuse" => Port {
            id: "com.tezbar.native.developer-excuse",
            commands: &["index"],
        },
        "useless-facts" => Port {
            id: "com.tezbar.native.useless-facts",
            commands: &["random-useless-fact", "today-s-useless-fact"],
        },
        "truth-or-dare" => Port {
            id: "com.tezbar.native.truth-or-dare",
            commands: &["play"],
        },
        "office-quotes" => Port {
            id: "com.tezbar.native.office-quotes",
            commands: &["index"],
        },
        "is-it-toxic-to" => Port {
            id: "com.tezbar.native.is-it-toxic-to",
            commands: &["index"],
        },
        "type-the-alphabet" => Port {
            id: "com.tezbar.native.type-the-alphabet",
            commands: &["typethealphabet"],
        },
        "minecraft-crafting-recipes" => Port {
            id: "com.tezbar.native.minecraft-crafting-recipes",
            commands: &["search-recipes"],
        },
        "nfl-information" => Port {
            id: "com.tezbar.native.nfl-information",
            commands: &["nfl-schedule", "nfl-news", "nfl-team"],
        },
        "social-network-trends" => Port {
            id: "com.tezbar.native.social-network-trends",
            commands: &["search-trends-of-social-network", "search-trends-of-social-network-menu-bar"],
        },
        "crunchbase" => Port {
            id: "com.tezbar.native.crunchbase",
            commands: &["index"],
        },
        "ingredients-lister" => Port {
            id: "com.tezbar.native.ingredients-lister",
            commands: &["index", "youtubeVideoIngridients"],
        },
        "ratio-calculator" => Port {
            id: "com.tezbar.native.ratio-calculator",
            commands: &["calculate-ratio"],
        },
        "better-deal" => Port {
            id: "com.tezbar.native.better-deal",
            commands: &["index", "view"],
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
            if self.0 == "social-network-trends" {
                tray::start::<Trends>(ctx)?;
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "social-network-trends" => tray::activate::<Trends>(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "social-network-trends" => tray::event::<Trends>(ctx, params).await,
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
                "developer-excuse" => developer_excuse::handle(ctx, command, op, payload, state).await,
                "useless-facts" => useless_facts::handle(ctx, command, op, payload, state).await,
                "truth-or-dare" => truth_or_dare::handle(ctx, command, op, payload, state).await,
                "office-quotes" => office_quotes::handle(ctx, command, op, payload, state).await,
                "is-it-toxic-to" => is_it_toxic_to::handle(ctx, command, op, payload, state).await,
                "type-the-alphabet" => type_the_alphabet::handle(ctx, command, op, payload, state).await,
                "minecraft-crafting-recipes" => minecraft_crafting_recipes::handle(ctx, command, op, payload, state).await,
                "nfl-information" => nfl_information::handle(ctx, command, op, payload, state).await,
                "social-network-trends" => social_network_trends::handle(ctx, command, op, payload, state).await,
                "crunchbase" => crunchbase::handle(ctx, command, op, payload, state).await,
                "ingredients-lister" => ingredients_lister::handle(ctx, command, op, payload, state).await,
                "ratio-calculator" => ratio_calculator::handle(ctx, command, op, payload, state).await,
                "better-deal" => better_deal::handle(ctx, command, op, payload, state).await,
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
