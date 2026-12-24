mod kit;
mod secret;
mod hetzner;
mod sevalla;
mod daytona;
mod alwaysdata;
mod virtfusion;
mod freedns;
mod infisical;
mod prisma_postgres;
mod spaceship;
mod zerossl;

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
        "hetzner" => Port {
            id: "com.tezbar.native.hetzner",
            commands: &["addProject", "manageProject", "manageServer"],
        },
        "sevalla" => Port {
            id: "com.tezbar.native.sevalla",
            commands: &["search-databases", "search-static-sites"],
        },
        "daytona" => Port {
            id: "com.tezbar.native.daytona",
            commands: &["create-sandbox", "run-code", "create-snapshot", "instant-sandbox", "read-documentation", "open-dashboard", "web-terminal", "manage-sandboxes"],
        },
        "alwaysdata" => Port {
            id: "com.tezbar.native.alwaysdata",
            commands: &["domains", "emails", "sites", "tokens"],
        },
        "virtfusion" => Port {
            id: "com.tezbar.native.virtfusion",
            commands: &["manage-panels"],
        },
        "freedns" => Port {
            id: "com.tezbar.native.freedns",
            commands: &["dns-records"],
        },
        "infisical" => Port {
            id: "com.tezbar.native.infisical",
            commands: &["manage-projects"],
        },
        "prisma-postgres" => Port {
            id: "com.tezbar.native.prisma-postgres",
            commands: &["create-prisma-postgres-database", "list-databases"],
        },
        "spaceship" => Port {
            id: "com.tezbar.native.spaceship",
            commands: &["check-domain-availability", "manage-domains"],
        },
        "zerossl" => Port {
            id: "com.tezbar.native.zerossl",
            commands: &["manage-certificates", "validate-csr"],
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
                "hetzner" => hetzner::handle(ctx, command, op, payload, state).await,
                "sevalla" => sevalla::handle(ctx, command, op, payload, state).await,
                "daytona" => daytona::handle(ctx, command, op, payload, state).await,
                "alwaysdata" => alwaysdata::handle(ctx, command, op, payload, state).await,
                "virtfusion" => virtfusion::handle(ctx, command, op, payload, state).await,
                "freedns" => freedns::handle(ctx, command, op, payload, state).await,
                "infisical" => infisical::handle(ctx, command, op, payload, state).await,
                "prisma-postgres" => prisma_postgres::handle(ctx, command, op, payload, state).await,
                "spaceship" => spaceship::handle(ctx, command, op, payload, state).await,
                "zerossl" => zerossl::handle(ctx, command, op, payload, state).await,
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
