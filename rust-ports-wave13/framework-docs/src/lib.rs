mod docs;
mod nextjs_docs;
mod react_docs;
mod supabase_docs;
mod shadcn_ui;
mod laravel_artisan;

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
        "nextjs-docs" => Port {
            id: "com.tezbar.native.nextjs-docs",
            commands: &["index"],
        },
        "react-docs" => Port {
            id: "com.tezbar.native.react-docs",
            commands: &["index"],
        },
        "supabase-docs" => Port {
            id: "com.tezbar.native.supabase-docs",
            commands: &["search-documentation"],
        },
        "shadcn-ui" => Port {
            id: "com.tezbar.native.shadcn-ui",
            commands: &["search-documentation", "search-components", "search-examples", "search-registries"],
        },
        "laravel-artisan" => Port {
            id: "com.tezbar.native.laravel-artisan",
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
                "nextjs-docs" => nextjs_docs::handle(ctx, command, op, payload, state).await,
                "react-docs" => react_docs::handle(ctx, command, op, payload, state).await,
                "supabase-docs" => supabase_docs::handle(ctx, command, op, payload, state).await,
                "shadcn-ui" => shadcn_ui::handle(ctx, command, op, payload, state).await,
                "laravel-artisan" => laravel_artisan::handle(ctx, command, op, payload, state).await,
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
