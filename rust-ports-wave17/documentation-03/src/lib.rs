mod awork;
mod farcaster;
mod kit;
mod mailboxlayer;
mod scrapbox_search;
mod secrets;
mod signin;
mod tray;
mod twitch_logs;
mod whisper;
mod zeabur;

use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tezbar_port_kit::reply;
use tray::Source;
use zeabur::menus::{Deployments, Projects};

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "scrapbox-search" => Port {
            id: "com.tezbar.native.scrapbox-search",
            commands: &["index"],
        },
        "zeabur" => Port {
            id: "com.tezbar.native.zeabur",
            commands: &["search-documentation", "search-templates", "manage-projects", "manage-servers", "deploy-project", "menu-bar-projects", "menu-bar-deployment", "send-email"],
        },
        "whisper" => Port {
            id: "com.tezbar.native.whisper",
            commands: &["whisper", "whisper-form", "whisper-selection", "retrieve-secret"],
        },
        "farcaster" => Port {
            id: "com.tezbar.native.farcaster",
            commands: &["search-trending-casts", "search-profiles"],
        },
        "awork" => Port {
            id: "com.tezbar.native.awork",
            commands: &["projects", "tasks", "newTasks", "myTasks", "privateTasks", "logTime", "createTask", "newAiThread"],
        },
        "mailboxlayer" => Port {
            id: "com.tezbar.native.mailboxlayer",
            commands: &["validate-email-address"],
        },
        "twitch-logs" => Port {
            id: "com.tezbar.native.twitch-logs",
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

    fn initialize<'a>(&'a self, ctx: &'a ExtensionContext) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if self.0 == "zeabur" {
                tray::start::<Projects>(ctx)?;
                tray::start::<Deployments>(ctx)?;
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match (self.0, params["key"].as_str()) {
                ("zeabur", Some(Projects::KEY)) => tray::activate::<Projects>(ctx).await,
                ("zeabur", Some(Deployments::KEY)) => tray::activate::<Deployments>(ctx).await,
                _ => Err("This extension has no such background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match (self.0, params["resourceId"].as_str()) {
                ("zeabur", Some(Projects::KEY)) => tray::event::<Projects>(ctx, params).await,
                ("zeabur", Some(Deployments::KEY)) => tray::event::<Deployments>(ctx, params).await,
                _ => Err("This extension has no such background work".into()),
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
                "scrapbox-search" => scrapbox_search::handle(ctx, command, op, payload, state).await,
                "zeabur" => zeabur::handle(ctx, command, op, payload, state).await,
                "whisper" => whisper::handle(ctx, command, op, payload, state).await,
                "farcaster" => farcaster::handle(ctx, command, op, payload, state).await,
                "awork" => awork::handle(ctx, command, op, payload, state).await,
                "mailboxlayer" => mailboxlayer::handle(ctx, command, op, payload, state).await,
                "twitch-logs" => twitch_logs::handle(ctx, command, op, payload, state).await,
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
