//! The menu with the open pull requests of an Azure DevOps organization. The access token stays in
//! memory: nothing of the account is stored for the next start of Tezbar.
use crate::ado_search;
use serde_json::{json, Value};
use std::{collections::HashMap, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::sync::{Mutex, Notify};

pub const OWNER: &str = "ado-search";
pub const KEY: &str = "menu-bar";
const EVERY: Duration = Duration::from_secs(15 * 60);
/// What the menu needs to ask Azure DevOps.
const ACCOUNT: [&str; 3] = ["organizationName", "projectName", "personalAccessToken"];

/// What the extension wants to show.
pub struct Menu {
    /// Beside the icon. Windows does not show it.
    pub title: String,
    pub tooltip: String,
    pub items: Vec<Value>,
    /// Addresses behind the ids of clickable items.
    pub targets: HashMap<String, String>,
}

struct Lease {
    prefs: Value,
    targets: HashMap<String, String>,
}

static LEASE: Mutex<Option<Lease>> = Mutex::const_new(None);
static WAKE: Notify = Notify::const_new();

fn account(prefs: &Value) -> Value {
    ACCOUNT.iter().map(|name| ((*name).to_owned(), prefs[*name].clone())).collect::<serde_json::Map<_, _>>().into()
}

async fn show(ctx: &ExtensionContext, lease: &mut Lease) -> Result<(), String> {
    let mut menu = ado_search::menu(&lease.prefs).await;
    menu.items.extend([
        json!({"id": "end", "kind": "separator", "title": ""}),
        json!({"id": "refresh", "title": "Refresh"}),
        json!({"id": "turn-off", "title": "Turn Off Menu"}),
    ]);
    let mut entry = json!({"resourceId": KEY, "tooltip": ui::clean_line(&menu.tooltip, 120), "icon": "resources/icon.png", "items": menu.items});
    if !menu.title.is_empty() {
        entry["title"] = json!(ui::clean_line(&menu.title, 60));
    }
    ui::checked(ctx.host("host.tray.set", entry).await?, "Tezbar could not show the menu")?;
    lease.targets = menu.targets;
    Ok(())
}

async fn activate(ctx: &ExtensionContext, prefs: &Value) -> Result<(), String> {
    let mut current = LEASE.lock().await;
    let mut lease = Lease { prefs: account(prefs), targets: HashMap::new() };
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
    // Busy means a refresh is running with an account it already has: do not wait for it.
    let Ok(mut current) = LEASE.try_lock() else { return };
    let Some(lease) = current.as_mut() else { return };
    let known = account(prefs);
    if lease.prefs != known {
        lease.prefs = known;
        WAKE.notify_one();
    }
}

pub async fn handle(ctx: &ExtensionContext, op: &str, payload: &Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    activate(ctx, &payload["preferences"]).await?;
    Ok(sdk::no_view(if cfg!(target_os = "macos") { "The pull requests are in the menu bar" } else { "The pull requests are in the system tray" }))
}

/// Tezbar restarted and hands back what `activate` stored.
pub async fn restored(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["key"] != KEY {
        return Err("Unknown background key".into());
    }
    activate(ctx, &json!({})).await?;
    Ok(json!(true))
}

pub async fn clicked(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    let mut current = LEASE.lock().await;
    let Some(lease) = current.as_mut().filter(|_| params["resourceId"] == KEY) else {
        return Err("Unknown menu".into());
    };
    match params["actionId"].as_str().unwrap_or_default() {
        "turn-off" => {
            ctx.host("host.background.release", json!({"key": KEY})).await?;
            ctx.host("host.tray.remove", json!({"resourceId": KEY})).await?;
            *current = None;
        }
        "refresh" => show(ctx, lease).await?,
        action => {
            if let Some(url) = lease.targets.get(action) {
                ui::open_url(ctx, url).await?;
            }
        }
    }
    Ok(json!(true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_menu_knows_only_the_account() {
        let known = account(&json!({"organizationName": "o", "projectName": "p", "personalAccessToken": "t", "email": "e", "team": "x"}));
        assert_eq!(known, json!({"organizationName": "o", "projectName": "p", "personalAccessToken": "t"}));
        assert_eq!(account(&json!({}))["personalAccessToken"], Value::Null);
    }
}
