mod kit;
mod places;
#[cfg(windows)]
mod detached;
#[cfg(windows)]
mod programs;
#[cfg(windows)]
mod registry;
#[cfg(windows)]
mod putty_sessions;
mod heidisql_sessions;
#[cfg(windows)]
mod winscp;
mod windows_to_linux_path;
mod unify_path_separator;
#[cfg(windows)]
mod remote_desktop;
#[cfg(windows)]
mod shell_apps;
mod next_lens;
#[cfg(windows)]
mod winutils;
#[cfg(windows)]
mod bcuninstaller;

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
        #[cfg(windows)]
        "putty-sessions" => Port {
            id: "com.tezbar.native.putty-sessions",
            commands: &["search-sessions"],
        },
        "heidisql-sessions" => Port {
            id: "com.tezbar.native.heidisql-sessions",
            commands: &["search-sessions"],
        },
        #[cfg(windows)]
        "winscp" => Port {
            id: "com.tezbar.native.winscp",
            commands: &["scp"],
        },
        "windows-to-linux-path" => Port {
            id: "com.tezbar.native.windows-to-linux-path",
            commands: &["windows-linux-path", "windows-linux-path-mnt"],
        },
        "unify-path-separator" => Port {
            id: "com.tezbar.native.unify-path-separator",
            commands: &["unify-path-separators-in-clipboard"],
        },
        #[cfg(windows)]
        "remote-desktop" => Port {
            id: "com.tezbar.native.remote-desktop",
            commands: &["recent-connections"],
        },
        #[cfg(windows)]
        "shell-apps" => Port {
            id: "com.tezbar.native.shell-apps",
            commands: &["shell-apps", "create-app"],
        },
        "next-lens" => Port {
            id: "com.tezbar.native.next-lens",
            commands: &["list-api-routes", "list-page-routes"],
        },
        #[cfg(windows)]
        "winutils" => Port {
            id: "com.tezbar.native.winutils",
            commands: &["winutils"],
        },
        #[cfg(windows)]
        "bcuninstaller" => Port {
            id: "com.tezbar.native.bcuninstaller",
            commands: &["list-applications"],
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
                #[cfg(windows)]
                "putty-sessions" => putty_sessions::handle(ctx, command, op, payload, state).await,
                "heidisql-sessions" => heidisql_sessions::handle(ctx, command, op, payload, state).await,
                #[cfg(windows)]
                "winscp" => winscp::handle(ctx, command, op, payload, state).await,
                "windows-to-linux-path" => windows_to_linux_path::handle(ctx, command, op, payload, state).await,
                "unify-path-separator" => unify_path_separator::handle(ctx, command, op, payload, state).await,
                #[cfg(windows)]
                "remote-desktop" => remote_desktop::handle(ctx, command, op, payload, state).await,
                #[cfg(windows)]
                "shell-apps" => shell_apps::handle(ctx, command, op, payload, state).await,
                "next-lens" => next_lens::handle(ctx, command, op, payload, state).await,
                #[cfg(windows)]
                "winutils" => winutils::handle(ctx, command, op, payload, state).await,
                #[cfg(windows)]
                "bcuninstaller" => bcuninstaller::handle(ctx, command, op, payload, state).await,
                _ => Err("Unknown extension".into()),
            };
            reply::settle(before, state, result)
        })
    }
}

pub async fn run(slug: &'static str) -> Result<(), String> {
    // Started again by itself with administrator rights, only to start one program.
    #[cfg(windows)]
    if let Some(code) = detached::helper() {
        std::process::exit(code);
    }
    let port = port(slug).ok_or("Unknown extension")?;
    sdk::serve(Adapter(slug, port)).await
}
