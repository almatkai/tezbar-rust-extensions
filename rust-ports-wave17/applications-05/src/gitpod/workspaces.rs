//! The workspaces of the user: which run, which rest, and opening, starting and stopping them.
use super::{ona::{Editor, Ona}, since};
use crate::kit::{self, array, index, note, tag, text, After, Fault, Page, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::ui;

pub fn home() -> Value {
    kit::listing("workspaces", json!({"live": true}))
}

pub async fn load(prefs: &Value, screen: &mut Value) -> Result<(), Fault> {
    let ona = Ona::new(prefs)?;
    if text(screen, "me").is_empty() {
        screen["me"] = json!(ona.me().await?);
    }
    screen["all"] = json!(ona.environments(text(screen, "me")).await?);
    Ok(())
}

pub fn running(workspace: &Value) -> bool {
    text(workspace, "phase") == "RUNNING"
}

pub fn stopped(workspace: &Value) -> bool {
    text(workspace, "phase") == "STOPPED"
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    let words = |(_, one): &(usize, &Value)| format!("{} {} {}", text(one, "name"), text(one, "place"), text(one, "branch"));
    let (rows, hidden) = kit::window(screen, array(&screen["all"]).iter().enumerate(), words);
    let refresh = kit::refresh(view);
    let mut sections = [("Active Workspaces", vec![]), ("Progressing Workspaces", vec![]), ("Inactive Workspaces", vec![])];
    for (at, one) in rows {
        let (place, color) = if running(one) { (0, "raycast-green") } else if stopped(one) { (2, "raycast-secondary-text") } else { (1, "raycast-orange") };
        let mut actions = vec![];
        if running(one) {
            actions.push(view.action("Open Workspace", "enter", at));
            actions.push(view.action("Stop Workspace", "stop", at));
            kit::key(view, "s");
        } else if stopped(one) {
            actions.push(view.action("Start Workspace", "start", at));
        }
        actions.push(refresh.clone());
        let phase = text(one, "phase").to_lowercase();
        let accessories = vec![tag(text(one, "trouble"), "raycast-red"), note(text(one, "branch")), tag(if place == 1 { phase.as_str() } else { "" }, color)];
        let row = kit::Row { id: text(one, "id"), title: text(one, "name"), subtitle: &since(text(one, "created")), icon: kit::icon("●", color), accessories, actions };
        sections[place].1.push(row.build());
    }
    let mut children: Vec<Value> = sections.into_iter().filter(|(_, rows)| !rows.is_empty()).map(|(title, rows)| ui::section(title, rows)).collect();
    if children.is_empty() {
        children.push(kit::nothing(screen, "No Workspaces", "Start one with the command “Open Contexts From Github”.", &[refresh]));
    }
    Page::new("Workspaces", kit::searchable(screen, "Search workspaces", hidden, children))
}

async fn has_vscode(ctx: &ExtensionContext) -> bool {
    let apps = ctx.host("host.apps.list", json!({})).await.unwrap_or_default();
    array(&apps).iter().any(|app| text(app, "bundleId").eq_ignore_ascii_case("com.microsoft.VSCode") || text(app, "name").to_lowercase().starts_with("visual studio code"))
}

/// Opens a running workspace in the editor of the settings. Returns what to tell the user.
pub async fn enter(ctx: &ExtensionContext, prefs: &Value, workspace: &Value) -> Result<(&'static str, &'static str), Fault> {
    let editor = text(prefs, "preferredEditor");
    if editor == "ssh" {
        // The host name that `ona environment ssh-config` sets up on this computer.
        open(ctx, &format!("ssh://{}.ona.environment", text(workspace, "id"))).await?;
        return Ok(("Opening the Workspace over SSH", "This needs “ona environment ssh-config” to have run once"));
    }
    let ona = Ona::new(prefs)?;
    let desktop = editor != "code" && has_vscode(ctx).await;
    let wanted = match (desktop, prefs["useLatest"] == true) {
        (true, true) => Editor::Insiders,
        (true, false) => Editor::Desktop,
        (false, _) => Editor::Browser,
    };
    open(ctx, &ona.editor(workspace, wanted).await?).await?;
    Ok(match (desktop, editor) {
        (true, _) => ("Launching Your Workspace", "It opens in VS Code"),
        (false, "code") => ("Launching Your Workspace", "It opens in the browser"),
        _ => ("VS Code Not Found", "The workspace opens in the browser instead"),
    })
}

async fn open(ctx: &ExtensionContext, target: &str) -> Result<(), String> {
    ui::checked(sdk::open(ctx, target).await?, "Tezbar could not open the workspace").map(|_| ())
}

pub async fn act(ctx: &ExtensionContext, prefs: &Value, verb: &str, data: &Value, screen: &Value) -> Result<After, Fault> {
    let workspace = index(data).and_then(|at| array(&screen["all"]).get(at)).ok_or("This workspace is gone. Refresh the list and try again.")?;
    let (id, name) = (text(workspace, "id"), text(workspace, "name"));
    match verb {
        "enter" => {
            let (title, message) = enter(ctx, prefs, workspace).await?;
            kit::said(title, message)
        }
        "stop" => {
            Ona::new(prefs)?.stop(id).await?;
            kit::changed("Stopping Your Workspace", name)
        }
        _ => {
            Ona::new(prefs)?.start(id).await?;
            kit::changed("Starting Your Workspace", name)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspaces_are_sorted_by_what_they_do() {
        let one = |id: &str, phase: &str| json!({"id": id, "name": id, "phase": phase, "branch": null});
        let mut screen = home();
        screen["all"] = json!([one("a", "STOPPED"), one("b", "RUNNING"), one("c", "STARTING")]);
        let mut view = View::default();
        let page = draw(&screen, &mut view);
        let titles: Vec<&str> = array(&page.root["children"]).iter().map(|section| text(&section["props"], "title")).collect();
        assert_eq!(titles, ["Active Workspaces", "Progressing Workspaces", "Inactive Workspaces"]);
        assert_eq!(page.root["children"][1]["children"][0]["props"]["actionIds"].as_array().unwrap().len(), 1);
        screen["query"] = json!("ничего");
        assert_eq!(draw(&screen, &mut View::default()).root["children"][0]["type"], "List.EmptyView");
    }
}
