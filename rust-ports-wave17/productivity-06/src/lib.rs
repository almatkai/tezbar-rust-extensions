mod cron;
mod focus_anchor;
mod inkdrop;
mod kit;
mod laravel_tips;
mod notion;
mod notion_researcher;
mod ollama_mind_map_generator;
mod quick_web;
mod rapidcap;
mod roam_api;
mod roam_notes;
mod roam_research;
mod secrets;
mod stamp;
mod task;

use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tezbar_port_kit::reply;

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "roam-research" => Port {
            id: "com.tezbar.native.roam-research",
            commands: &["index", "random", "search", "new-graph", "quick-capture", "instant-capture-default-graph", "manage-templates", "create-graph-quicklink", "outbox-view", "outbox-retry"],
        },
        "notion_researcher" => Port {
            id: "com.tezbar.native.notion_researcher",
            commands: &["addPaper", "createDatabase", "addConcept"],
        },
        "cron" => Port {
            id: "com.tezbar.native.cron",
            commands: &["index", "time"],
        },
        "quick-web" => Port {
            id: "com.tezbar.native.quick-web",
            commands: &["index", "add_url", "edit_url_list", "edit_arg_list", "export_configs", "import_configs"],
        },
        "rapidcap" => Port {
            id: "com.tezbar.native.rapidcap",
            commands: &["view-all-cards", "create-card"],
        },
        "laravel-tips" => Port {
            id: "com.tezbar.native.laravel-tips",
            commands: &["random", "search", "sync"],
        },
        "inkdrop" => Port {
            id: "com.tezbar.native.inkdrop",
            commands: &["search-notes", "create-note"],
        },
        "ollama-mind-map-generator" => Port {
            id: "com.tezbar.native.ollama-mind-map-generator",
            commands: &["generate-mind-map"],
        },
        // The Focus Anchor app exists only for macOS.
        "focus-anchor" => Port {
            id: "com.tezbar.native.focus-anchor",
            commands: if cfg!(target_os = "macos") { &["index"] } else { &[] },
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
                "roam-research" => roam_research::handle(ctx, command, op, payload, state).await,
                "notion_researcher" => notion_researcher::handle(ctx, command, op, payload, state).await,
                "cron" => cron::handle(ctx, command, op, payload, state).await,
                "quick-web" => quick_web::handle(ctx, command, op, payload, state).await,
                "rapidcap" => rapidcap::handle(ctx, command, op, payload, state).await,
                "laravel-tips" => laravel_tips::handle(ctx, command, op, payload, state).await,
                "inkdrop" => inkdrop::handle(ctx, command, op, payload, state).await,
                "ollama-mind-map-generator" => ollama_mind_map_generator::handle(ctx, command, op, payload, state).await,
                "focus-anchor" => focus_anchor::handle(ctx, command, op, payload, state).await,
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
