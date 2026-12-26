mod hypersonic;
mod github_copilot;
mod github_for_enterprise;
mod codesnap;
mod prettier;
mod znotch;
mod mem;
mod github;
mod kit;
mod secrets;
mod time;
mod tray;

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
        "hypersonic" => Port {
            id: "com.tezbar.native.hypersonic",
            commands: &["index", "active-todos"],
        },
        "github-copilot" => Port {
            id: "com.tezbar.native.github-copilot",
            commands: &["view-tasks", "create-task", "assign-issue", "copilot-usage", "github-copilot-tasks"],
        },
        "github-for-enterprise" => Port {
            id: "com.tezbar.native.github-for-enterprise",
            commands: &["issues-create", "issues-open", "issues-search", "prs-open", "prs", "search-repositories", "notifications", "unread-notifications"],
        },
        "codesnap" => Port {
            id: "com.tezbar.native.codesnap",
            commands: &["index"],
        },
        "prettier" => Port {
            id: "com.tezbar.native.prettier",
            commands: &["formatJavaScript", "formatTypeScript", "formatJSON", "formatCSS", "formatHTML"],
        },
        "znotch" => Port {
            id: "com.tezbar.native.znotch",
            // zNotch exists only for macOS.
            commands: if cfg!(target_os = "macos") { &["hide", "show", "toggle"] } else { &[] },
        },
        "mem" => Port {
            id: "com.tezbar.native.mem",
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
        match self.0 {
            "github-copilot" | "github-for-enterprise" => "0.1.1",
            _ => env!("CARGO_PKG_VERSION"),
        }
    }

    fn commands(&self) -> &'static [&'static str] {
        self.1.commands
    }

    fn initialize<'a>(&'a self, ctx: &'a ExtensionContext) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "hypersonic" => tray::start::<hypersonic::ActiveTasks>(ctx)?,
                "github-copilot" => tray::start::<github_copilot::MenuTasks>(ctx)?,
                "github-for-enterprise" => tray::start::<github_for_enterprise::Unread>(ctx)?,
                _ => {}
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "hypersonic" => tray::activate::<hypersonic::ActiveTasks>(ctx, params).await,
                "github-copilot" => tray::activate::<github_copilot::MenuTasks>(ctx, params).await,
                "github-for-enterprise" => tray::activate::<github_for_enterprise::Unread>(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "hypersonic" => tray::event::<hypersonic::ActiveTasks>(ctx, params).await,
                "github-copilot" => tray::event::<github_copilot::MenuTasks>(ctx, params).await,
                "github-for-enterprise" => tray::event::<github_for_enterprise::Unread>(ctx, params).await,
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
                "hypersonic" => hypersonic::handle(ctx, command, op, payload, state).await,
                "github-copilot" => github_copilot::handle(ctx, command, op, payload, state).await,
                "github-for-enterprise" => github_for_enterprise::handle(ctx, command, op, payload, state).await,
                "codesnap" => codesnap::handle(ctx, command, op, payload, state).await,
                "prettier" => prettier::handle(ctx, command, op, payload, state).await,
                "znotch" => znotch::handle(ctx, command, op, payload, state).await,
                "mem" => mem::handle(ctx, command, op, payload, state).await,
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
