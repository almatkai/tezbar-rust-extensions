mod atlassian_data_center;
mod context7;
mod kit;
mod places;
mod process;
mod project_companion;
mod quick_git;
mod quicksnip;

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
        "atlassian-data-center" => Port {
            id: "com.tezbar.native.atlassian-data-center",
            commands: &["confluence-search-content", "confluence-search-user", "confluence-search-space", "jira-search-issue", "jira-board-view", "jira-worklog-view", "jira-notification-view", "jira-manage-field"],
        },
        "context7" => Port {
            id: "com.tezbar.native.context7",
            commands: &["search-libraries", "my-libraries", "search-documentation", "my-snippets"],
        },
        "quick-git" => Port {
            id: "com.tezbar.native.quick-git",
            commands: &["quick-git", "set-repo"],
        },
        "project-companion" => Port {
            id: "com.tezbar.native.project-companion",
            commands: &["index"],
        },
        "quicksnip" => Port {
            id: "com.tezbar.native.quicksnip",
            commands: &["find-snippet"],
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
                "atlassian-data-center" => atlassian_data_center::handle(ctx, command, op, payload, state).await,
                "context7" => context7::handle(ctx, command, op, payload, state).await,
                "quick-git" => quick_git::handle(ctx, command, op, payload, state).await,
                "project-companion" => project_companion::handle(ctx, command, op, payload, state).await,
                "quicksnip" => quicksnip::handle(ctx, command, op, payload, state).await,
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
