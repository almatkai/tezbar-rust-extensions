mod evernote;
mod hackmd;
mod lunatask;
mod workflowy_inbox;
mod twos;
mod shiori_sh;
mod mastodon;
mod bring;
mod homey;
mod penpot;
mod shared;
mod tab;
mod tray;
mod vault;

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
        "evernote" => Port {
            id: "com.tezbar.native.evernote",
            commands: &["search-notes", "search-tasks"],
        },
        "hackmd" => Port {
            id: "com.tezbar.native.hackmd",
            commands: &["browse-notes", "view-release-notes", "create-note", "view-history"],
        },
        "lunatask" => Port {
            id: "com.tezbar.native.lunatask",
            commands: &["new-task", "add-area", "list-areas"],
        },
        "workflowy-inbox" => Port {
            id: "com.tezbar.native.workflowy-inbox",
            commands: &["index", "view"],
        },
        "twos" => Port {
            id: "com.tezbar.native.twos",
            commands: &["add-thing", "search-things", "create-list"],
        },
        "shiori-sh" => Port {
            id: "com.tezbar.native.shiori-sh",
            commands: &["search-links", "save-link", "save-tab", "menu-bar"],
        },
        "mastodon" => Port {
            id: "com.tezbar.native.mastodon",
            commands: &["post-simple-status", "post-status", "bookmark", "my-status", "home", "menu-bar-notifications"],
        },
        "bring" => Port {
            id: "com.tezbar.native.bring",
            commands: &["index"],
        },
        "homey" => Port {
            id: "com.tezbar.native.homey",
            commands: &["flows", "devices"],
        },
        "penpot" => Port {
            id: "com.tezbar.native.penpot",
            commands: &["search-files", "search-projects"],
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
            tray::start(ctx, self.0)?;
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(tray::restored(ctx, self.0, params))
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(tray::clicked(ctx, self.0, params))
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
            tray::learn(ctx, self.0, &payload["preferences"]).await;
            let result = match self.0 {
                slug if tray::is_menu(slug, command) => tray::handle(ctx, slug, op, payload).await,
                "evernote" => evernote::handle(ctx, command, op, payload, state).await,
                "hackmd" => hackmd::handle(ctx, command, op, payload, state).await,
                "lunatask" => lunatask::handle(ctx, command, op, payload, state).await,
                "workflowy-inbox" => workflowy_inbox::handle(ctx, command, op, payload, state).await,
                "twos" => twos::handle(ctx, command, op, payload, state).await,
                "shiori-sh" => shiori_sh::handle(ctx, command, op, payload, state).await,
                "mastodon" => mastodon::handle(ctx, command, op, payload, state).await,
                "bring" => bring::handle(ctx, command, op, payload, state).await,
                "homey" => homey::handle(ctx, command, op, payload, state).await,
                "penpot" => penpot::handle(ctx, command, op, payload, state).await,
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
