//! Ray Code: its only ordinary command checks the workspace setting and explains what is here.
use crate::kit::{self, Panel, Place};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const GUIDE: &str = "https://www.raycast.com/1weiho/ray-code";

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => show(payload, state).await,
        "extension:invoke-action" => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(done) = kit::common(ctx, &verb, &data).await {
                return done;
            }
            match verb.as_str() {
                "folder" => {
                    let folder = folder(payload).ok_or("Choose a workspace folder in the settings first")?;
                    let reply = ctx.host("host.shell.open", json!({"target": folder.to_string_lossy()})).await?;
                    ui::checked(reply, "Tezbar could not open the folder")?;
                    Ok(sdk::unchanged())
                }
                _ => show(payload, state).await,
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

fn folder(payload: &Value) -> Option<PathBuf> {
    let text = kit::preference(payload, "workspaceRoot");
    match text.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => Some(kit::home()?.join(rest.trim_start_matches(['/', '\\']))),
        _ => (!text.is_empty()).then(|| PathBuf::from(text)),
    }
}

/// `None` when the folder is missing; otherwise whether it is a Git repository.
async fn look(folder: &Path) -> Option<bool> {
    let folder = folder.to_owned();
    tokio::task::spawn_blocking(move || folder.is_dir().then(|| folder.join(".git").exists())).await.ok().flatten()
}

async fn show(payload: &Value, state: &mut Value) -> CoreResult {
    let limits = "The agent itself worked through tools in Raycast AI Chat. Tezbar has no such tools, so nothing here reads, changes or runs anything in your workspace.";
    let Some(folder) = folder(payload) else {
        return Ok(kit::setup(state, "Choose a workspace folder", "Open the settings and set Workspace Root Directory to the project you work on."));
    };
    let shown = folder.to_string_lossy();
    let Some(git) = look(&folder).await else {
        let body = format!("{shown} does not exist or is not a folder. Choose another one in the settings.");
        return Ok(kit::setup(state, "The workspace folder was not found", &body));
    };
    let name = folder.file_name().map_or(shown.clone(), |n| n.to_string_lossy());
    let automatic = payload["preferences"]["autoEdit"] == true;
    let mut view = View::default();
    let mut actions = vec![view.act("Open Workspace Folder", "folder", Value::Null)];
    actions.push(view.act("Copy Path", "copy", shown.as_ref()));
    actions.push(view.act("Open Settings", "settings", Value::Null));
    actions.push(view.act("Read the Original Guide", "open", GUIDE));
    actions.push(view.act("Refresh", "refresh", Value::Null));
    let markdown = format!(
        "# {}\n\nThe workspace folder is set and can be read.\n\n## What works in Tezbar\n\n{}",
        ui::escape_markdown(&name),
        ui::escape_markdown(limits),
    );
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    root["metadata"] = Place::Detail.metadata(vec![
        Place::Detail.label("Folder", &shown),
        Place::Detail.label("Git Repository", if git { "Yes" } else { "No" }),
        Place::Detail.label("Auto Edit", if automatic { "On" } else { "Off" }),
    ]);
    Ok(view.finish(state, "Ray Code", root))
}
