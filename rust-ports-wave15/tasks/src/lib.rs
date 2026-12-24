mod tasklink;
mod atomtick;
mod keeply;
mod mnemosyne;
mod notaday;
mod kaneo_for_raycast;
mod habitify_raycast;
mod workflowy;
mod singularityapp;
mod dida365;
mod kit;
mod time;
mod vault;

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
        "tasklink" => Port {
            id: "com.tezbar.native.tasklink",
            commands: &["issue_id_to_html_link", "issue_id_to_markdown_link", "open_selected_issues"],
        },
        "atomtick" => Port {
            id: "com.tezbar.native.atomtick",
            commands: &["analog-clock", "copy-atomic-time"],
        },
        "keeply" => Port {
            id: "com.tezbar.native.keeply",
            commands: &["search-bookmarks", "add-bookmark"],
        },
        "mnemosyne" => Port {
            id: "com.tezbar.native.mnemosyne",
            commands: &["mneme", "quick-mneme"],
        },
        "notaday" => Port {
            id: "com.tezbar.native.notaday",
            commands: &["search-entries", "create-entry", "manage-tags", "manage-spaces", "manage-channels"],
        },
        "kaneo-for-raycast" => Port {
            id: "com.tezbar.native.kaneo-for-raycast",
            commands: &["list-projects", "create-task", "notifications", "my-tasks"],
        },
        "habitify-raycast" => Port {
            id: "com.tezbar.native.habitify-raycast",
            commands: &["index", "current-time-of-day", "areas", "today-stats"],
        },
        "workflowy" => Port {
            id: "com.tezbar.native.workflowy",
            commands: &["search-nodes", "quick-capture", "quick-capture-advanced", "add-to-today", "open-bookmark", "view-workflowy", "browse-tags", "complete-task", "sync-now"],
        },
        "singularityapp" => Port {
            id: "com.tezbar.native.singularityapp",
            commands: &["home", "add-task", "zen-mode"],
        },
        "dida365" => Port {
            id: "com.tezbar.native.dida365",
            commands: &["add-task", "tasks", "today-tasks", "postpone-task", "clipboard-to-task"],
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
                "tasklink" => tasklink::handle(ctx, command, op, payload, state).await,
                "atomtick" => atomtick::handle(ctx, command, op, payload, state).await,
                "keeply" => keeply::handle(ctx, command, op, payload, state).await,
                "mnemosyne" => mnemosyne::handle(ctx, command, op, payload, state).await,
                "notaday" => notaday::handle(ctx, command, op, payload, state).await,
                "kaneo-for-raycast" => kaneo_for_raycast::handle(ctx, command, op, payload, state).await,
                "habitify-raycast" => habitify_raycast::handle(ctx, command, op, payload, state).await,
                "workflowy" => workflowy::handle(ctx, command, op, payload, state).await,
                "singularityapp" => singularityapp::handle(ctx, command, op, payload, state).await,
                "dida365" => dida365::handle(ctx, command, op, payload, state).await,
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
