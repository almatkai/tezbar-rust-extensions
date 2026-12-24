#[cfg(windows)]
mod detached;
mod apps;
mod git;
mod kit;
mod places;
mod process;
#[cfg(windows)]
mod registry;

mod adb;
#[cfg(windows)]
mod scoop;
#[cfg(windows)]
mod wsl_manager;
#[cfg(windows)]
mod windows_environment_variables;
#[cfg(windows)]
mod windows_domain;
mod kill_node_modules;
mod port_from_project_name;
mod git_co_authors;
mod git_batch_tools;
mod chmod_lookup;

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
        "adb" => Port {
            id: "com.tezbar.native.adb",
            commands: &["adb-current-activity", "adb-screenshots", "adb-open-locale-settings", "adb-open-developer-settings", "adb-toggle-layout-bounds", "adb-wifi", "adb-airplane", "adb-dark-mode", "adb-uninstall", "adb-clear-app-data", "adb-force-stop", "adb-soft-kill", "adb-font-size", "adb-display-size", "adb-large-font-display", "adb-reset-font-display", "adb-open-url", "adb-write", "adb-animation-scale", "adb-restart"],
        },
        #[cfg(windows)]
        "scoop" => Port {
            id: "com.tezbar.native.scoop",
            commands: &["installed", "search", "outdated", "list-buckets", "add-bucket"],
        },
        #[cfg(windows)]
        "wsl-manager" => Port {
            id: "com.tezbar.native.wsl-manager",
            commands: &["list-distros", "open-project"],
        },
        #[cfg(windows)]
        "windows-environment-variables" => Port {
            id: "com.tezbar.native.windows-environment-variables",
            commands: &["list-envvars", "edit-path", "add-envvar"],
        },
        #[cfg(windows)]
        "windows-domain" => Port {
            id: "com.tezbar.native.windows-domain",
            commands: &["my-user", "search-user"],
        },
        "kill-node-modules" => Port {
            id: "com.tezbar.native.kill-node-modules",
            commands: &["kill-node-modules"],
        },
        "port-from-project-name" => Port {
            id: "com.tezbar.native.port-from-project-name",
            commands: &["generate-port", "view-port-history"],
        },
        "git-co-authors" => Port {
            id: "com.tezbar.native.git-co-authors",
            commands: &["choose-coauthor", "add-or-edit-author", "clear-authors", "load-co-authors"],
        },
        "git-batch-tools" => Port {
            id: "com.tezbar.native.git-batch-tools",
            commands: &["batch-pull", "batch-status"],
        },
        "chmod-lookup" => Port {
            id: "com.tezbar.native.chmod-lookup",
            commands: &["chmod"],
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
                "adb" => adb::handle(ctx, command, op, payload, state).await,
                #[cfg(windows)]
                "scoop" => scoop::handle(ctx, command, op, payload, state).await,
                #[cfg(windows)]
                "wsl-manager" => wsl_manager::handle(ctx, command, op, payload, state).await,
                #[cfg(windows)]
                "windows-environment-variables" => windows_environment_variables::handle(ctx, command, op, payload, state).await,
                #[cfg(windows)]
                "windows-domain" => windows_domain::handle(ctx, command, op, payload, state).await,
                "kill-node-modules" => kill_node_modules::handle(ctx, command, op, payload, state).await,
                "port-from-project-name" => port_from_project_name::handle(ctx, command, op, payload, state).await,
                "git-co-authors" => git_co_authors::handle(ctx, command, op, payload, state).await,
                "git-batch-tools" => git_batch_tools::handle(ctx, command, op, payload, state).await,
                "chmod-lookup" => chmod_lookup::handle(ctx, command, op, payload, state).await,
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
