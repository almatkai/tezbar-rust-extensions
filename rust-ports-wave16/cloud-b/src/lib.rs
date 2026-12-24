mod digitalocean;
mod heroku;
mod render;
mod raycast_fly;
mod porkbun;
mod nextdns;
mod github_codespaces;
mod e2b;
mod hugging_face;
mod bitbucket_search_self_hosted;
mod productboard;
mod nextcloud;
mod shlink;

mod kit;
mod tray;
mod vault;

use serde_json::{json, Value};
use github_codespaces::Active;
use tezbar_port_kit::reply;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "digitalocean" => Port {
            id: "com.tezbar.native.digitalocean",
            commands: &["search-container-registry", "search-databases", "search-domains", "search-droplets", "search-kubernetes-clusters", "search-projects", "search-app-platform"],
        },
        "heroku" => Port {
            id: "com.tezbar.native.heroku",
            commands: &["apps"],
        },
        "render" => Port {
            id: "com.tezbar.native.render",
            commands: &["view-services"],
        },
        "raycast-fly" => Port {
            id: "com.tezbar.native.raycast-fly",
            commands: &["index"],
        },
        "porkbun" => Port {
            id: "com.tezbar.native.porkbun",
            commands: &["domain-pricing", "ping", "create-dns-record", "edit-dns-record", "delete-dns-record", "retrieve-dns-records", "retrieve-ssl-bundle", "retrieve-all-domains", "retrieve-account-balance"],
        },
        "nextdns" => Port {
            id: "com.tezbar.native.nextdns",
            commands: &["allowlist", "denylist", "logs", "status"],
        },
        "github-codespaces" => Port {
            id: "com.tezbar.native.github-codespaces",
            commands: &["open-codespace", "active-codespaces"],
        },
        "e2b" => Port {
            id: "com.tezbar.native.e2b",
            commands: &["run-code"],
        },
        "hugging-face" => Port {
            id: "com.tezbar.native.hugging-face",
            commands: &["searchModels", "searchDatasets"],
        },
        "bitbucket-search-self-hosted" => Port {
            id: "com.tezbar.native.bitbucket-search-self-hosted",
            commands: &["searchRepositories", "searchMyOpenPullRequests"],
        },
        "productboard" => Port {
            id: "com.tezbar.native.productboard",
            commands: &["notes", "objectives"],
        },
        "nextcloud" => Port {
            id: "com.tezbar.native.nextcloud",
            commands: &["search", "favorites", "activity", "deck", "notes"],
        },
        "shlink" => Port {
            id: "com.tezbar.native.shlink",
            commands: &["shorten-url", "list-shortened-urls"],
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
            if self.0 == "github-codespaces" {
                tray::start::<Active>(ctx)?;
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "github-codespaces" => tray::activate::<Active>(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "github-codespaces" => tray::event::<Active>(ctx, params).await,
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
                "digitalocean" => digitalocean::handle(ctx, command, op, payload, state).await,
                "heroku" => heroku::handle(ctx, command, op, payload, state).await,
                "render" => render::handle(ctx, command, op, payload, state).await,
                "raycast-fly" => raycast_fly::handle(ctx, command, op, payload, state).await,
                "porkbun" => porkbun::handle(ctx, command, op, payload, state).await,
                "nextdns" => nextdns::handle(ctx, command, op, payload, state).await,
                "github-codespaces" => github_codespaces::handle(ctx, command, op, payload, state).await,
                "e2b" => e2b::handle(ctx, command, op, payload, state).await,
                "hugging-face" => hugging_face::handle(ctx, command, op, payload, state).await,
                "bitbucket-search-self-hosted" => bitbucket_search_self_hosted::handle(ctx, command, op, payload, state).await,
                "productboard" => productboard::handle(ctx, command, op, payload, state).await,
                "nextcloud" => nextcloud::handle(ctx, command, op, payload, state).await,
                "shlink" => shlink::handle(ctx, command, op, payload, state).await,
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
