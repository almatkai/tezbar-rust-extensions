#[path = "5devs.rs"]
mod x5devs;
mod cardpointers;
mod chance;
mod cuid2_generator;
mod keeper_security;
mod kit;
mod rclone_raycast;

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
        "5devs" => Port {
            id: "com.tezbar.native.5devs",
            commands: &["empresa", "pessoa", "endereco", "veiculo", "cartao", "uteis"],
        },
        "cardpointers" => Port {
            id: "com.tezbar.native.cardpointers",
            commands: &["search-cards", "top-cards", "search-offers", "top-offers"],
        },
        "rclone-raycast" => Port {
            id: "com.tezbar.native.rclone-raycast",
            commands: &["list-remotes", "create-remote", "run-operation", "start-daemon"],
        },
        "keeper-security" => Port {
            id: "com.tezbar.native.keeper-security",
            commands: &["my-vault", "generate-password", "generate-password-quick", "generate-passphrase"],
        },
        "cuid2-generator" => Port {
            id: "com.tezbar.native.cuid2-generator",
            commands: &["generate"],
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
                "5devs" => x5devs::handle(ctx, command, op, payload, state).await,
                "cardpointers" => cardpointers::handle(ctx, command, op, payload, state).await,
                "rclone-raycast" => rclone_raycast::handle(ctx, command, op, payload, state).await,
                "keeper-security" => keeper_security::handle(ctx, command, op, payload, state).await,
                "cuid2-generator" => cuid2_generator::handle(ctx, command, op, payload, state).await,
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
