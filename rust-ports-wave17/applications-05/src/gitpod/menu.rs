//! The menu with the workspaces. The access token stays in memory: nothing of the account is stored
//! for the next start of Tezbar.
use super::{ona, ona::Ona, since, workspaces};
use crate::kit::{self, text, Fault};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::sync::{Mutex, Notify};

pub const KEY: &str = "menubar";
const EVERY: Duration = Duration::from_secs(5 * 60);
/// What the menu needs to know of the settings.
const ACCOUNT: [&str; 5] = ["access_token", "gitpodUrl", "preferredEditor", "preferredEditorClass", "useLatest"];
const ACTIVE: usize = 40;
const RECENT: usize = 7;

struct Lease {
    prefs: Value,
    /// The id of the user, once it is known.
    me: String,
    workspaces: Vec<Value>,
}

static LEASE: Mutex<Option<Lease>> = Mutex::const_new(None);
static WAKE: Notify = Notify::const_new();

fn account(prefs: &Value) -> Value {
    ACCOUNT.iter().map(|name| ((*name).to_owned(), prefs[*name].clone())).collect::<serde_json::Map<_, _>>().into()
}

async fn fetch(lease: &mut Lease) -> Result<(), Fault> {
    let ona = Ona::new(&lease.prefs)?;
    if lease.me.is_empty() {
        lease.me = ona.me().await?;
    }
    lease.workspaces = ona.environments(&lease.me).await?;
    Ok(())
}

/// The entries. `trouble` says why the workspaces are not known.
fn entries(known: bool, workspaces: &[Value], trouble: &str) -> Vec<Value> {
    let heading = |id: &str, title: &str| json!({"id": id, "kind": "section", "title": title, "enabled": false});
    let line = |id: &str| json!({"id": id, "kind": "separator", "title": ""});
    let entry = |id: &str, title: &str| json!({"id": id, "title": title});
    let mut items = vec![];
    if !trouble.is_empty() {
        items.push(json!({"id": "trouble", "title": ui::clean_line(trouble, 200), "enabled": false}));
        items.push(line("line-trouble"));
    } else if known {
        let row = |one: &Value, note: &str| {
            let title = [ui::clean_line(text(one, "name"), 80), since(text(one, "created")), note.to_owned()];
            let title: Vec<String> = title.into_iter().filter(|part| !part.is_empty()).collect();
            json!({"id": format!("w-{}", text(one, "id")), "title": title.join(" · "), "enabled": workspaces::running(one) || workspaces::stopped(one)})
        };
        items.push(heading("active", "Active Workspaces"));
        items.extend(workspaces.iter().filter(|one| !workspaces::stopped(one)).take(ACTIVE).map(|one| row(one, &if workspaces::running(one) { String::new() } else { text(one, "phase").to_lowercase() })));
        items.push(heading("recent", "Recent Workspaces"));
        items.extend(workspaces.iter().filter(|one| workspaces::stopped(one)).take(RECENT).map(|one| row(one, "")));
        items.extend([line("line-new"), entry("empty", "Launch New Empty Workspace"), line("line-links")]);
    }
    items.extend([entry("dashboard", "Dashboard"), entry("projects", "My Projects"), entry("settings", "My Settings"), entry("docs", "Documentation")]);
    items.extend([line("line-end"), entry("preferences", "Command Preferences"), entry("refresh", "Refresh"), entry("turn-off", "Turn Off Menu")]);
    items
}

async fn show(ctx: &ExtensionContext, lease: &mut Lease) -> Result<(), String> {
    let known = ona::has_token(&lease.prefs);
    let trouble = if known { fetch(lease).await.err().map(|fault| fault.title).unwrap_or_default() } else { String::new() };
    let items = entries(known, &lease.workspaces, &trouble);
    let entry = json!({"resourceId": KEY, "tooltip": "Gitpod workspaces", "icon": "resources/icon.png", "items": items});
    ui::checked(ctx.host("host.tray.set", entry).await?, "Tezbar could not show the menu").map(|_| ())
}

async fn activate(ctx: &ExtensionContext, prefs: &Value) -> Result<(), String> {
    let mut current = LEASE.lock().await;
    let mut lease = Lease { prefs: account(prefs), me: String::new(), workspaces: vec![] };
    show(ctx, &mut lease).await?;
    let kept = ctx.host("host.background.retain", json!({"key": KEY, "durable": true, "data": {}})).await;
    if kept.is_ok_and(|reply| reply["retained"] == true) {
        *current = Some(lease);
        return Ok(());
    }
    // Without the lease the menu would freeze: show nothing instead.
    let _ = ctx.host("host.tray.remove", json!({"resourceId": KEY})).await;
    *current = None;
    Err("Tezbar could not keep the menu running. Try again.".into())
}

/// Keeps the menu current. It does nothing until the menu command has run.
pub fn start(ctx: &ExtensionContext) -> Result<(), String> {
    let background = ctx.clone();
    ctx.spawn(async move {
        loop {
            tokio::select! {
                _ = tokio::time::sleep(EVERY) => {}
                _ = WAKE.notified() => {}
            }
            if let Some(lease) = LEASE.lock().await.as_mut() {
                // A failed update is tried again next time.
                let _ = show(&background, lease).await;
            }
        }
    })
}

/// After a restart the menu has no token until any command of the extension runs.
pub fn learn_account(prefs: &Value) {
    // Busy means an update is running with an account it already has: do not wait for it.
    let Ok(mut current) = LEASE.try_lock() else { return };
    let Some(lease) = current.as_mut() else { return };
    let known = account(prefs);
    if prefs.is_object() && lease.prefs != known {
        (lease.prefs, lease.me, lease.workspaces) = (known, String::new(), vec![]);
        WAKE.notify_one();
    }
}

pub async fn handle(ctx: &ExtensionContext, op: &str, payload: &Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    activate(ctx, &payload["preferences"]).await?;
    Ok(sdk::no_view(if cfg!(target_os = "macos") { "Your workspaces are in the menu bar" } else { "Your workspaces are in the system tray" }))
}

/// Tezbar restarted and hands back what `activate` stored.
pub async fn restored(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["key"] != KEY {
        return Err("Unknown background key".into());
    }
    activate(ctx, &json!({})).await?;
    Ok(json!(true))
}

/// Does what an entry says. `true` when the workspaces changed.
async fn choose(ctx: &ExtensionContext, lease: &Lease, action: &str) -> Result<bool, Fault> {
    let page = |path: &str| Ok::<_, Fault>(format!("{}{path}", ona::website(&lease.prefs)?));
    let url = match action {
        "dashboard" => page("/")?,
        "projects" => page("/projects")?,
        "settings" => page("/settings/profile")?,
        "docs" => "https://ona.com/docs".into(),
        "preferences" => {
            kit::open_settings(ctx).await?;
            return Ok(false);
        }
        "refresh" => return Ok(true),
        "empty" => {
            Ona::new(&lease.prefs)?.create("https://github.com/gitpod-io/empty", text(&lease.prefs, "preferredEditorClass")).await?;
            return Ok(true);
        }
        _ => {
            let id = action.strip_prefix("w-").unwrap_or_default();
            let Some(workspace) = lease.workspaces.iter().find(|one| text(one, "id") == id) else { return Ok(true) };
            if workspaces::stopped(workspace) {
                Ona::new(&lease.prefs)?.start(id).await?;
                return Ok(true);
            }
            if workspaces::running(workspace) {
                workspaces::enter(ctx, &lease.prefs, workspace).await?;
            }
            return Ok(false);
        }
    };
    ui::open_url(ctx, &url).await?;
    Ok(false)
}

pub async fn clicked(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    let mut current = LEASE.lock().await;
    let Some(lease) = current.as_mut().filter(|_| params["resourceId"] == KEY) else {
        return Err("Unknown menu".into());
    };
    let action = text(params, "actionId");
    if action == "turn-off" {
        ctx.host("host.background.release", json!({"key": KEY})).await?;
        ctx.host("host.tray.remove", json!({"resourceId": KEY})).await?;
        *current = None;
        return Ok(json!(true));
    }
    match choose(ctx, lease, action).await {
        Ok(false) => {}
        Ok(true) => show(ctx, lease).await?,
        // A menu has no place for a message, so the system shows it.
        Err(fault) => {
            ctx.host("host.notifications.show", json!({"id": "gitpod-menu", "title": fault.title, "body": fault.message})).await?;
        }
    }
    Ok(json!(true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_menu_shows_only_what_it_knows() {
        let ids = |items: Vec<Value>| items.iter().map(|one| text(one, "id").to_owned()).collect::<Vec<_>>();
        let links = ids(entries(false, &[], ""));
        assert_eq!(links[0], "dashboard");
        assert_eq!(ids(entries(true, &[], "No network"))[..2], ["trouble", "line-trouble"]);
        let all: Vec<Value> = (0..200).map(|n| json!({"id": format!("{n:08}"), "name": "x", "phase": if n % 2 == 0 { "RUNNING" } else { "STOPPED" }})).collect();
        let items = ids(entries(true, &all, ""));
        assert_eq!(items.iter().filter(|id| id.starts_with("w-")).count(), ACTIVE + RECENT);
        assert!(items.len() < 128);
    }

    #[test]
    fn the_menu_knows_only_the_account() {
        let known = account(&json!({"access_token": "t", "githubToken": "g"}));
        assert!(known["access_token"] == "t" && known.get("githubToken").is_none());
    }
}
