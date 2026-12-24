mod bitbucket;
mod cloudflare;
mod kit;
mod laravel_forge;
mod proxmox;
mod secret;
mod tray;
mod uploadthing;

use bitbucket::inbox::Notifications;
use laravel_forge::deploys::Deployments;
use serde_json::{json, Value};
use tezbar_port_kit::reply;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "bitbucket" => Port {
            id: "com.tezbar.native.bitbucket",
            commands: &["searchRepositories", "searchMyOpenPullRequests", "searchAllPullRequests", "notifications"],
        },
        "cloudflare" => Port {
            id: "com.tezbar.native.cloudflare",
            commands: &["view-sites", "view-zone-analytics", "view-zone-settings", "view-ssl-certificates", "search-dns-records", "quick-create-dns-record", "dns-toolkit", "purge-cache", "view-pages", "view-deployments", "view-members", "view-audit-logs", "view-workers", "view-worker-routes"],
        },
        "laravel-forge" => Port {
            id: "com.tezbar.native.laravel-forge",
            commands: &["index", "check-deploy-status"],
        },
        "proxmox" => Port {
            id: "com.tezbar.native.proxmox",
            commands: &["index", "storage", "manage-servers"],
        },
        "uploadthing" => Port {
            id: "com.tezbar.native.uploadthing",
            commands: &["upload-files", "upload-from-clipboard", "list-files"],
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
            match self.0 {
                "bitbucket" => tray::start::<Notifications>(ctx)?,
                "laravel-forge" => tray::start::<Deployments>(ctx)?,
                _ => {}
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "bitbucket" => tray::activate::<Notifications>(ctx, params).await,
                "laravel-forge" => tray::activate::<Deployments>(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "bitbucket" => tray::event::<Notifications>(ctx, params).await,
                "laravel-forge" => tray::event::<Deployments>(ctx, params).await,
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
                "bitbucket" => bitbucket::handle(ctx, command, op, payload, state).await,
                "cloudflare" => cloudflare::handle(ctx, command, op, payload, state).await,
                "laravel-forge" => laravel_forge::handle(ctx, command, op, payload, state).await,
                "proxmox" => proxmox::handle(ctx, command, op, payload, state).await,
                "uploadthing" => uploadthing::handle(ctx, command, op, payload, state).await,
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
