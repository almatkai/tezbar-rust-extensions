mod conventional_comments;
mod fork_repositories;
mod git;
mod kit;
mod launch;
mod places;
mod process;
mod quick_open_project;
mod repository_manager;
mod search;
mod windows_terminal;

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
        "quick-open-project" => Port {
            id: "com.tezbar.native.quick-open-project",
            commands: &["index"],
        },
        "repository-manager" => Port {
            id: "com.tezbar.native.repository-manager",
            commands: &["list"],
        },
        "fork-repositories" => Port {
            id: "com.tezbar.native.fork-repositories",
            commands: &["fork-repositories", "menu-bar"],
        },
        "windows-terminal" => Port {
            id: "com.tezbar.native.windows-terminal",
            commands: if cfg!(windows) { &["open-profile", "open-with-terminal"] } else { &[] },
        },
        "conventional-comments" => Port {
            id: "com.tezbar.native.conventional-comments",
            commands: &["comment", "commit"],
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
            if self.0 == "fork-repositories" {
                // Not from a command: its tasks end when its session does.
                fork_repositories::watch(ctx)?;
            }
            Ok(json!({"ready": true}))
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
                "quick-open-project" => quick_open_project::handle(ctx, command, op, payload, state).await,
                "repository-manager" => repository_manager::handle(ctx, command, op, payload, state).await,
                "fork-repositories" => fork_repositories::handle(ctx, command, op, payload, state).await,
                "windows-terminal" => windows_terminal::handle(ctx, command, op, payload, state).await,
                "conventional-comments" => conventional_comments::handle(ctx, command, op, payload, state).await,
                _ => Err("Unknown extension".into()),
            };
            reply::settle(before, state, result)
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "fork-repositories" => fork_repositories::activate(ctx, params).await,
                _ => Err("This extension has no background task".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "fork-repositories" => fork_repositories::clicked(ctx, params).await,
                _ => Err("This extension has no menu".into()),
            }
        })
    }
}

pub async fn run(slug: &'static str) -> Result<(), String> {
    let port = port(slug).ok_or("Unknown extension")?;
    sdk::serve(Adapter(slug, port)).await
}
