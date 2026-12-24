mod api;
mod coolify;
mod html_text;
mod kit;
mod secret;
mod tray;
mod gotify;
mod changedetection_io;
mod litellm;
mod tududi;
mod shelve;
mod grist;
mod archisteamfarm;
mod sendportal;
mod picgo;

use coolify::Deployments;
use litellm::Usage;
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
        "coolify" => Port {
            id: "com.tezbar.native.coolify",
            commands: &["servers", "resources", "menu-bar-deployments", "search-deployments", "teams", "projects", "private-keys"],
        },
        "gotify" => Port {
            id: "com.tezbar.native.gotify",
            commands: &["messages"],
        },
        "changedetection-io" => Port {
            id: "com.tezbar.native.changedetection-io",
            commands: &["list-watches"],
        },
        "litellm" => Port {
            id: "com.tezbar.native.litellm",
            commands: &["menu-bar-usage", "usage"],
        },
        "tududi" => Port {
            id: "com.tezbar.native.tududi",
            commands: &["all-tasks", "create-task", "create-note", "all-notes", "today-tasks"],
        },
        "shelve" => Port {
            id: "com.tezbar.native.shelve",
            commands: &["encrypt", "decrypt"],
        },
        "grist" => Port {
            id: "com.tezbar.native.grist",
            commands: &["search-organizations"],
        },
        "archisteamfarm" => Port {
            id: "com.tezbar.native.archisteamfarm",
            commands: &["dashboard", "copy-2fa"],
        },
        "sendportal" => Port {
            id: "com.tezbar.native.sendportal",
            commands: &["subscribers", "templates"],
        },
        "picgo" => Port {
            id: "com.tezbar.native.picgo",
            commands: &["upload-images", "plugin-search", "plugin-management", "uploader-management"],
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
                "coolify" => tray::start::<Deployments>(ctx)?,
                "litellm" => tray::start::<Usage>(ctx)?,
                _ => {}
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "coolify" => tray::activate::<Deployments>(ctx, params).await,
                "litellm" => tray::activate::<Usage>(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "coolify" => tray::event::<Deployments>(ctx, params).await,
                "litellm" => tray::event::<Usage>(ctx, params).await,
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
                "coolify" => coolify::handle(ctx, command, op, payload, state).await,
                "gotify" => gotify::handle(ctx, command, op, payload, state).await,
                "changedetection-io" => changedetection_io::handle(ctx, command, op, payload, state).await,
                "litellm" => litellm::handle(ctx, command, op, payload, state).await,
                "tududi" => tududi::handle(ctx, command, op, payload, state).await,
                "shelve" => shelve::handle(ctx, command, op, payload, state).await,
                "grist" => grist::handle(ctx, command, op, payload, state).await,
                "archisteamfarm" => archisteamfarm::handle(ctx, command, op, payload, state).await,
                "sendportal" => sendportal::handle(ctx, command, op, payload, state).await,
                "picgo" => picgo::handle(ctx, command, op, payload, state).await,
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
