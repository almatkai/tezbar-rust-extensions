mod vn_textify;
mod obscurify_ai;
mod redactcast;
mod fillerama;
mod create_barcode;
mod qr_code_sharing;
mod number_formatter;
mod private_subnet_generator;
mod rut_generator;
mod swiss_dummy_data;
mod barcode;
mod history;
mod picture;
mod secrets;
mod shared;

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
        "vn-textify" => Port {
            id: "com.tezbar.native.vn-textify",
            commands: &["vntelex-transform"],
        },
        "obscurify-ai" => Port {
            id: "com.tezbar.native.obscurify-ai",
            commands: &["show-models", "refresh-models"],
        },
        "redactcast" => Port {
            id: "com.tezbar.native.redactcast",
            commands: &["mask-clipboard", "rehydrate-clipboard", "force-sync-rules"],
        },
        "fillerama" => Port {
            id: "com.tezbar.native.fillerama",
            commands: &["generate-filler", "generate-headline"],
        },
        "create-barcode" => Port {
            id: "com.tezbar.native.create-barcode",
            commands: &["create-barcode"],
        },
        "qr-code-sharing" => Port {
            id: "com.tezbar.native.qr-code-sharing",
            commands: &["show-data"],
        },
        "number-formatter" => Port {
            id: "com.tezbar.native.number-formatter",
            commands: &["format-number"],
        },
        "private-subnet-generator" => Port {
            id: "com.tezbar.native.private-subnet-generator",
            commands: &["generate-private-ipv4-prefix", "generate-private-ipv6-prefix"],
        },
        "rut-generator" => Port {
            id: "com.tezbar.native.rut-generator",
            commands: &["generate-rut"],
        },
        "swiss-dummy-data" => Port {
            id: "com.tezbar.native.swiss-dummy-data",
            commands: &["generate-ssn"],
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
                "vn-textify" => vn_textify::handle(ctx, command, op, payload, state).await,
                "obscurify-ai" => obscurify_ai::handle(ctx, command, op, payload, state).await,
                "redactcast" => redactcast::handle(ctx, command, op, payload, state).await,
                "fillerama" => fillerama::handle(ctx, command, op, payload, state).await,
                "create-barcode" => create_barcode::handle(ctx, command, op, payload, state).await,
                "qr-code-sharing" => qr_code_sharing::handle(ctx, command, op, payload, state).await,
                "number-formatter" => number_formatter::handle(ctx, command, op, payload, state).await,
                "private-subnet-generator" => private_subnet_generator::handle(ctx, command, op, payload, state).await,
                "rut-generator" => rut_generator::handle(ctx, command, op, payload, state).await,
                "swiss-dummy-data" => swiss_dummy_data::handle(ctx, command, op, payload, state).await,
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
