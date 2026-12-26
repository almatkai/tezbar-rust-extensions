mod apple_tv_remote;
mod dokploy;
mod ideate;
mod kit;
mod productlane;
mod secrets;
mod shell;
mod tautulli;
mod tray;
mod webbites;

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
        "apple-tv-remote" => Port {
            id: "com.tezbar.native.apple-tv-remote",
            commands: &["remote", "ask", "setup", "launch-app", "play-pause", "home", "menubar", "up", "down", "left", "right", "select", "back", "volume-up", "volume-down", "skip-forward", "skip-back", "context-menu", "app-switcher", "control-center", "sleep", "wake", "screensaver", "type-text"],
        },
        "dokploy" => Port {
            id: "com.tezbar.native.dokploy",
            commands: &["instances", "deploy-service", "deployments", "menu-bar"],
        },
        "ideate" => Port {
            id: "com.tezbar.native.ideate",
            commands: &["create-project", "add-init-preset", "manage-presets"],
        },
        "webbites" => Port {
            id: "com.tezbar.native.webbites",
            commands: &["webbites", "save-to-webbites"],
        },
        "tautulli" => Port {
            id: "com.tezbar.native.tautulli",
            commands: &["view-tautulli-streams"],
        },
        "productlane" => Port {
            id: "com.tezbar.native.productlane",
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
            match self.0 {
                "apple-tv-remote" => tray::start::<apple_tv_remote::Bar>(ctx)?,
                "dokploy" => tray::start::<dokploy::Bar>(ctx)?,
                _ => {}
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "apple-tv-remote" => tray::activate::<apple_tv_remote::Bar>(ctx, params).await,
                "dokploy" => tray::activate::<dokploy::Bar>(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "apple-tv-remote" => tray::event::<apple_tv_remote::Bar>(ctx, params).await,
                "dokploy" => tray::event::<dokploy::Bar>(ctx, params).await,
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
                "apple-tv-remote" => apple_tv_remote::handle(ctx, command, op, payload, state).await,
                "dokploy" => dokploy::handle(ctx, command, op, payload, state).await,
                "ideate" => ideate::handle(ctx, command, op, payload, state).await,
                "webbites" => webbites::handle(ctx, command, op, payload, state).await,
                "tautulli" => tautulli::handle(ctx, command, op, payload, state).await,
                "productlane" => productlane::handle(ctx, command, op, payload, state).await,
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
