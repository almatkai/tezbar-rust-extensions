mod create_link;
mod job;
mod kit;
#[cfg(target_os = "macos")]
mod laravel_valet;
mod node_version_manager;
mod places;
mod process;
mod recent_excel;
mod tabs;
mod tmux_cheatsheet;
#[cfg(windows)]
mod winget;
mod youtrack;

use serde_json::Value;
use tezbar_port_kit::reply;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "tmux-cheatsheet" => Port {
            id: "com.tezbar.native.tmux-cheatsheet",
            commands: &["tmux-cheatsheet"],
        },
        // WinGet exists only on Windows, and Laravel Valet only on macOS.
        "winget" => Port {
            id: "com.tezbar.native.winget",
            commands: if cfg!(windows) { &["search", "installed", "upgradable", "upgrade-all", "export", "import"] } else { &[] },
        },
        "laravel-valet" => Port {
            id: "com.tezbar.native.laravel-valet",
            commands: if cfg!(target_os = "macos") { &["index"] } else { &[] },
        },
        "youtrack" => Port {
            id: "com.tezbar.native.youtrack",
            commands: &["browse", "create"],
        },
        "node-version-manager" => Port {
            id: "com.tezbar.native.node-version-manager",
            commands: &["list", "list-remote", "install", "default"],
        },
        "create-link" => Port {
            id: "com.tezbar.native.create-link",
            commands: &["copy-clipboard-for-slack", "copy-plain-text", "copy-html", "copy-markdown", "copy-custom", "show-tabs"],
        },
        "recent-excel" => Port {
            id: "com.tezbar.native.recent-excel",
            commands: &["search-recent-excel-sheets"],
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
                "tmux-cheatsheet" => tmux_cheatsheet::handle(ctx, command, op, payload, state).await,
                #[cfg(windows)]
                "winget" => winget::handle(ctx, command, op, payload, state).await,
                #[cfg(target_os = "macos")]
                "laravel-valet" => laravel_valet::handle(ctx, command, op, payload, state).await,
                "youtrack" => youtrack::handle(ctx, command, op, payload, state).await,
                "node-version-manager" => node_version_manager::handle(ctx, command, op, payload, state).await,
                "create-link" => create_link::handle(ctx, command, op, payload, state).await,
                "recent-excel" => recent_excel::handle(ctx, command, op, payload, state).await,
                _ => Err("This extension does not work on this system".into()),
            };
            reply::settle(before, state, result)
        })
    }
}

pub async fn run(slug: &'static str) -> Result<(), String> {
    let port = port(slug).ok_or("Unknown extension")?;
    sdk::serve(Adapter(slug, port)).await
}
