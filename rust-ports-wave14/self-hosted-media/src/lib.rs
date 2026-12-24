mod kit;
mod vault;
mod xml;

mod jellyfin;
mod immich;
mod umami;
mod linkace;
mod kutt;
mod homebox;
mod papra;
mod owncloud;
mod seafile;
mod freshrss;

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
        "jellyfin" => Port {
            id: "com.tezbar.native.jellyfin",
            commands: &["list-movies-series", "list-collections", "scheduled-tasks", "recent-sessions"],
        },
        "immich" => Port {
            id: "com.tezbar.native.immich",
            commands: &["api-keys", "explore", "library"],
        },
        "umami" => Port {
            id: "com.tezbar.native.umami",
            commands: &["show-profile", "view-websites", "view-users", "view-websites-menu-bar"],
        },
        "linkace" => Port {
            id: "com.tezbar.native.linkace",
            commands: &["add-link-to-linkace", "quick-add-link"],
        },
        "kutt" => Port {
            id: "com.tezbar.native.kutt",
            commands: &["create-link", "search-links"],
        },
        "homebox" => Port {
            id: "com.tezbar.native.homebox",
            commands: &["home", "search-items", "search-labels", "search-locations"],
        },
        "papra" => Port {
            id: "com.tezbar.native.papra",
            commands: &["organizations"],
        },
        "owncloud" => Port {
            id: "com.tezbar.native.owncloud",
            commands: &["search-files"],
        },
        "seafile" => Port {
            id: "com.tezbar.native.seafile",
            commands: &["search-files"],
        },
        "freshrss" => Port {
            id: "com.tezbar.native.freshrss",
            commands: &["index", "today", "starred", "random", "feeds"],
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
            if self.0 == "umami" {
                umami::start(ctx)?;
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "umami" => umami::background_activate(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "umami" => umami::background_event(ctx, params).await,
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
                "jellyfin" => jellyfin::handle(ctx, command, op, payload, state).await,
                "immich" => immich::handle(ctx, command, op, payload, state).await,
                "umami" => umami::handle(ctx, command, op, payload, state).await,
                "linkace" => linkace::handle(ctx, command, op, payload, state).await,
                "kutt" => kutt::handle(ctx, command, op, payload, state).await,
                "homebox" => homebox::handle(ctx, command, op, payload, state).await,
                "papra" => papra::handle(ctx, command, op, payload, state).await,
                "owncloud" => owncloud::handle(ctx, command, op, payload, state).await,
                "seafile" => seafile::handle(ctx, command, op, payload, state).await,
                "freshrss" => freshrss::handle(ctx, command, op, payload, state).await,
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
