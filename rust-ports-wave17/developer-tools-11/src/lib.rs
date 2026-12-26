mod certificate_viewer;
mod foundry_cast_cli;
mod kit;
mod net;
mod orca;
mod places;
mod process;
mod secrets;
mod storybook_launcher;
mod supabase;
mod tembo;
mod tray;
mod watchkey;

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
        "certificate-viewer" => Port {
            id: "com.tezbar.native.certificate-viewer",
            commands: &["decode-certificate", "download-certificate"],
        },
        "foundry-cast-cli" => Port {
            id: "com.tezbar.native.foundry-cast-cli",
            commands: &["index"],
        },
        "watchkey" => Port {
            id: "com.tezbar.native.watchkey",
            commands: &["set-key", "get-key", "delete-key", "update-key", "import-key"],
        },
        "orca" => Port {
            id: "com.tezbar.native.orca",
            commands: &["list-agents", "agents-summary", "add-prompt", "run-prompt", "ask-bot", "ask-default-bot", "list-automations", "list-projects", "search-sessions"],
        },
        "supabase" => Port {
            id: "com.tezbar.native.supabase",
            commands: &["list-projects"],
        },
        "tembo" => Port {
            id: "com.tezbar.native.tembo",
            commands: &["create-task", "view-tasks", "menubar-tasks"],
        },
        "storybook-launcher" => Port {
            id: "com.tezbar.native.storybook-launcher",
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
            if self.0 == "tembo" {
                tray::start::<tembo::Bar>(ctx)?;
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "tembo" => tray::activate::<tembo::Bar>(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "tembo" => tray::event::<tembo::Bar>(ctx, params).await,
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
                "certificate-viewer" => certificate_viewer::handle(ctx, command, op, payload, state).await,
                "foundry-cast-cli" => foundry_cast_cli::handle(ctx, command, op, payload, state).await,
                "watchkey" => watchkey::handle(ctx, command, op, payload, state).await,
                "orca" => orca::handle(ctx, command, op, payload, state).await,
                "supabase" => supabase::handle(ctx, command, op, payload, state).await,
                "tembo" => tembo::handle(ctx, command, op, payload, state).await,
                "storybook-launcher" => storybook_launcher::handle(ctx, command, op, payload, state).await,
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
