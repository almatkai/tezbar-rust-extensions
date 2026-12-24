mod kit;
mod random;
mod tabletop_dice_roller;
mod dice_tiles;
mod rollcast;
mod xkcd_password_generator;
mod dinopass;
mod rubiks_cube_timer;
mod number_to_stacks;
mod party_parrot;
mod equation_solver;
mod nterm_calculator;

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
        "tabletop-dice-roller" => Port {
            id: "com.tezbar.native.tabletop-dice-roller",
            commands: &["dice-roll"],
        },
        "dice-tiles" => Port {
            id: "com.tezbar.native.dice-tiles",
            commands: &["index"],
        },
        "rollcast" => Port {
            id: "com.tezbar.native.rollcast",
            commands: &["index"],
        },
        "xkcd-password-generator" => Port {
            id: "com.tezbar.native.xkcd-password-generator",
            commands: &["index"],
        },
        "dinopass" => Port {
            id: "com.tezbar.native.dinopass",
            commands: &["simple-password", "strong-password"],
        },
        "rubiks-cube-timer" => Port {
            id: "com.tezbar.native.rubiks-cube-timer",
            commands: &["rubiks-cube-timer"],
        },
        "number-to-stacks" => Port {
            id: "com.tezbar.native.number-to-stacks",
            commands: &["number-to-stacks"],
        },
        "party-parrot" => Port {
            id: "com.tezbar.native.party-parrot",
            commands: &["index"],
        },
        "equation-solver" => Port {
            id: "com.tezbar.native.equation-solver",
            commands: &["equation-solver"],
        },
        "nterm-calculator" => Port {
            id: "com.tezbar.native.nterm-calculator",
            commands: &["nterm-calculator"],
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
                "tabletop-dice-roller" => tabletop_dice_roller::handle(ctx, command, op, payload, state).await,
                "dice-tiles" => dice_tiles::handle(ctx, command, op, payload, state).await,
                "rollcast" => rollcast::handle(ctx, command, op, payload, state).await,
                "xkcd-password-generator" => xkcd_password_generator::handle(ctx, command, op, payload, state).await,
                "dinopass" => dinopass::handle(ctx, command, op, payload, state).await,
                "rubiks-cube-timer" => rubiks_cube_timer::handle(ctx, command, op, payload, state).await,
                "number-to-stacks" => number_to_stacks::handle(ctx, command, op, payload, state).await,
                "party-parrot" => party_parrot::handle(ctx, command, op, payload, state).await,
                "equation-solver" => equation_solver::handle(ctx, command, op, payload, state).await,
                "nterm-calculator" => nterm_calculator::handle(ctx, command, op, payload, state).await,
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
