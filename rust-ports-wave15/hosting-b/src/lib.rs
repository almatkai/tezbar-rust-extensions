mod kit;
mod secrets;
mod microsoft_tenant_id;
mod desec;
mod dreamhost;
mod vanguard_backup;
mod gatus_status;
mod uploadkit;
mod spinupwp;
mod deployhq;
mod cpanel;
mod paymenter;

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
        "microsoft-tenant-id" => Port {
            id: "com.tezbar.native.microsoft-tenant-id",
            commands: &["find-tenant-id", "resolve-from-clipboard", "lookup-by-tenant-id"],
        },
        "desec" => Port {
            id: "com.tezbar.native.desec",
            commands: &["domain-management"],
        },
        "dreamhost" => Port {
            id: "com.tezbar.native.dreamhost",
            commands: &["manage-dns-records"],
        },
        "vanguard-backup" => Port {
            id: "com.tezbar.native.vanguard-backup",
            commands: &["search-backup-destinations", "search-backup-tasks", "search-remote-servers"],
        },
        "gatus-status" => Port {
            id: "com.tezbar.native.gatus-status",
            commands: &["list-statuses"],
        },
        "uploadkit" => Port {
            id: "com.tezbar.native.uploadkit",
            commands: &["upload-image"],
        },
        "spinupwp" => Port {
            id: "com.tezbar.native.spinupwp",
            commands: &["spinupwp-dashboard", "spinupwp-servers", "spinupwp-sites", "spinupwp-events", "spinupwp-accounts"],
        },
        "deployhq" => Port {
            id: "com.tezbar.native.deployhq",
            commands: &["searchProjects"],
        },
        "cpanel" => Port {
            id: "com.tezbar.native.cpanel",
            commands: &["email-accounts", "domains", "databases", "files", "account", "ftp-accounts", "api-tokens"],
        },
        "paymenter" => Port {
            id: "com.tezbar.native.paymenter",
            commands: &["invoices", "tickets", "users"],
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
                "microsoft-tenant-id" => microsoft_tenant_id::handle(ctx, command, op, payload, state).await,
                "desec" => desec::handle(ctx, command, op, payload, state).await,
                "dreamhost" => dreamhost::handle(ctx, command, op, payload, state).await,
                "vanguard-backup" => vanguard_backup::handle(ctx, command, op, payload, state).await,
                "gatus-status" => gatus_status::handle(ctx, command, op, payload, state).await,
                "uploadkit" => uploadkit::handle(ctx, command, op, payload, state).await,
                "spinupwp" => spinupwp::handle(ctx, command, op, payload, state).await,
                "deployhq" => deployhq::handle(ctx, command, op, payload, state).await,
                "cpanel" => cpanel::handle(ctx, command, op, payload, state).await,
                "paymenter" => paymenter::handle(ctx, command, op, payload, state).await,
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
