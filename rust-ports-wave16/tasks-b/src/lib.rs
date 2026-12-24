//! Thirteen task, time tracking and project extensions, one executable each.
mod checklist;
mod clockify;
mod everhour;
mod google;
mod google_calendar_quickadd;
mod jira2git;
mod jira_time_tracking;
mod kit;
mod outline_document_search;
mod plane;
mod project_hub;
mod redmine;
mod shortcut;
mod simple_memo;
mod taskplane;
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
        "checklist" => Port {
            id: "com.tezbar.native.checklist",
            commands: &["show-checklists"],
        },
        "everhour" => Port {
            id: "com.tezbar.native.everhour",
            commands: &["index", "recentTasks", "currentTimer"],
        },
        "clockify" => Port {
            id: "com.tezbar.native.clockify",
            commands: &["index", "clockifymenu"],
        },
        "jira-time-tracking" => Port {
            id: "com.tezbar.native.jira-time-tracking",
            commands: &["index", "viewLoggedTime"],
        },
        "redmine" => Port {
            id: "com.tezbar.native.redmine",
            commands: &["open-issues", "created-by-me", "issue"],
        },
        "taskplane" => Port {
            id: "com.tezbar.native.taskplane",
            commands: &["browse-tasks", "create-task", "sign-out"],
        },
        "plane" => Port {
            id: "com.tezbar.native.plane",
            commands: &["create-work-item", "search-work-items", "search-projects"],
        },
        "shortcut" => Port {
            id: "com.tezbar.native.shortcut",
            commands: &["assigned-stories", "show-iterations", "show-epics", "create-story", "search-stories"],
        },
        "outline-document-search" => Port {
            id: "com.tezbar.native.outline-document-search",
            commands: &["search-outline-documents", "manage-outline-instances"],
        },
        "google-calendar-quickadd" => Port {
            id: "com.tezbar.native.google-calendar-quickadd",
            commands: &["create-event", "select-default-calendar"],
        },
        "jira2git" => Port {
            id: "com.tezbar.native.jira2git",
            commands: &["transform"],
        },
        "project-hub" => Port {
            id: "com.tezbar.native.project-hub",
            commands: &["manage-projects"],
        },
        "simple-memo" => Port {
            id: "com.tezbar.native.simple-memo",
            commands: &["create-memo", "search-memos", "quick-memo"],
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
            if self.0 == "clockify" {
                clockify::menu::start(ctx)?;
            }
            Ok(serde_json::json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "clockify" => clockify::menu::restored(ctx, params).await,
                _ => Err("Unknown background key".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "clockify" => clockify::menu::clicked(ctx, params).await,
                _ => Err("Unknown menu".into()),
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
                "checklist" => checklist::handle(ctx, command, op, payload, state).await,
                "everhour" => everhour::handle(ctx, command, op, payload, state).await,
                "clockify" => clockify::handle(ctx, command, op, payload, state).await,
                "jira-time-tracking" => jira_time_tracking::handle(ctx, command, op, payload, state).await,
                "redmine" => redmine::handle(ctx, command, op, payload, state).await,
                "taskplane" => taskplane::handle(ctx, command, op, payload, state).await,
                "plane" => plane::handle(ctx, command, op, payload, state).await,
                "shortcut" => shortcut::handle(ctx, command, op, payload, state).await,
                "outline-document-search" => outline_document_search::handle(ctx, command, op, payload, state).await,
                "google-calendar-quickadd" => google_calendar_quickadd::handle(ctx, command, op, payload, state).await,
                "jira2git" => jira2git::handle(ctx, command, op, payload, state).await,
                "project-hub" => project_hub::handle(ctx, command, op, payload, state).await,
                "simple-memo" => simple_memo::handle(ctx, command, op, payload, state).await,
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
