#[path = "2fa_directory.rs"]
mod x2fa_directory;
mod charged;
mod early_tools_news;
mod invoice_generator;
mod kit;
mod lucky_surf;
mod moment;
mod ohdear;
mod popicons;
mod trovu;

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
        "trovu" => Port { id: "com.tezbar.native.trovu", commands: &["index"] },
        "popicons" => Port { id: "com.tezbar.native.popicons", commands: &["browse-popicons"] },
        "charged" => Port {
            id: "com.tezbar.native.charged",
            commands: &[
                "starknetConverterCommand",
                "cairoBookCommand",
                "starknetEcosystemSearchCommand",
                "starknetStatsCommand",
                "starknetChadsCommand",
                "starknetUtilsCommand",
                "starknetTransactionBuilderCommand",
            ],
        },
        "invoice-generator" => Port { id: "com.tezbar.native.invoice-generator", commands: &["generate-invoice"] },
        "lucky-surf" => Port { id: "com.tezbar.native.lucky-surf", commands: &["lucky-surf"] },
        "ohdear" => Port { id: "com.tezbar.native.ohdear", commands: &["index"] },
        "2fa-directory" => Port { id: "com.tezbar.native.2fa-directory", commands: &["index"] },
        "early-tools-news" => Port { id: "com.tezbar.native.early-tools-news", commands: &["early-tools-news"] },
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
                "trovu" => trovu::handle(ctx, command, op, payload, state).await,
                "popicons" => popicons::handle(ctx, command, op, payload, state).await,
                "charged" => charged::handle(ctx, command, op, payload, state).await,
                "invoice-generator" => invoice_generator::handle(ctx, command, op, payload, state).await,
                "lucky-surf" => lucky_surf::handle(ctx, command, op, payload, state).await,
                "ohdear" => ohdear::handle(ctx, command, op, payload, state).await,
                "2fa-directory" => x2fa_directory::handle(ctx, command, op, payload, state).await,
                "early-tools-news" => early_tools_news::handle(ctx, command, op, payload, state).await,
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
