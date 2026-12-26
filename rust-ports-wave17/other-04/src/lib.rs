mod aleph;
mod bambu_lab;
mod bazinga_tools;
mod debank;
mod hashnode;
mod kit;
mod markup;
mod moji;
mod places;
mod plexus;
mod process;
mod pubme;
mod secrets;
mod simpread;
mod solana_explorer;
mod worktrees;

use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tezbar_port_kit::reply;

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    let (id, commands): (_, &'static [&'static str]) = match slug {
        "aleph" => ("com.tezbar.native.aleph", &["remove", "reverse", "to-hebrew", "to-latin"]),
        "bambu-lab" => ("com.tezbar.native.bambu-lab", &["bambulab-control", "bambulab-print"]),
        "bazinga-tools" => ("com.tezbar.native.bazinga-tools", &["bazinga"]),
        "debank" => ("com.tezbar.native.debank", &["index"]),
        "hashnode" => ("com.tezbar.native.hashnode", &["featured", "best", "new", "new_story", "my_stories"]),
        "moji" => ("com.tezbar.native.moji", &["index"]),
        "plexus" => ("com.tezbar.native.plexus", &["plexus"]),
        "pubme" => ("com.tezbar.native.pubme", &["index"]),
        "simpread" => ("com.tezbar.native.simpread", &["sr"]),
        "solana-explorer" => ("com.tezbar.native.solana-explorer", &["mainnet", "testnet", "devnet"]),
        "worktrees" => ("com.tezbar.native.worktrees", &["view", "add"]),
        _ => return None,
    };
    Some(Port { id, commands })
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
                "aleph" => aleph::handle(ctx, command, op, payload, state).await,
                "bambu-lab" => bambu_lab::handle(ctx, command, op, payload, state).await,
                "bazinga-tools" => bazinga_tools::handle(ctx, command, op, payload, state).await,
                "debank" => debank::handle(ctx, command, op, payload, state).await,
                "hashnode" => hashnode::handle(ctx, command, op, payload, state).await,
                "moji" => moji::handle(ctx, command, op, payload, state).await,
                "plexus" => plexus::handle(ctx, command, op, payload, state).await,
                "pubme" => pubme::handle(ctx, command, op, payload, state).await,
                "simpread" => simpread::handle(ctx, command, op, payload, state).await,
                "solana-explorer" => solana_explorer::handle(ctx, command, op, payload, state).await,
                "worktrees" => worktrees::handle(ctx, command, op, payload, state).await,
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
