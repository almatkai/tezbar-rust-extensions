//! The menu-bar commands of Harvest and Reclaim. One process serves one extension, so there is
//! one menu at most. The access token stays in memory: what Tezbar stores for the next start
//! holds only the display preferences.
use crate::{harvest, reclaim_ai, shared};
use serde_json::{json, Map, Value};
use std::{collections::HashMap, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tokio::sync::{Mutex, Notify};

const EVERY: Duration = Duration::from_secs(60);

/// What the extension wants to show.
pub struct Menu {
    /// Beside the icon. Windows does not show it.
    pub title: String,
    pub tooltip: String,
    pub items: Vec<Value>,
    /// Verb and data behind the ids of clickable items.
    pub targets: HashMap<String, (String, Value)>,
}

struct Lease {
    key: &'static str,
    /// Display preferences and, once a command has run in this process, the account ones.
    prefs: Value,
    targets: HashMap<String, (String, Value)>,
}

static LEASE: Mutex<Option<Lease>> = Mutex::const_new(None);
static WAKE: Notify = Notify::const_new();

/// The menu command of an extension, its account preferences and its display preferences.
struct Spec {
    key: &'static str,
    account: &'static [&'static str],
    display: &'static [&'static str],
}

fn spec(slug: &str) -> Option<Spec> {
    match slug {
        "harvest" => Some(Spec {
            key: "menu-bar",
            account: &["token", "accountID"],
            display: &["showTimerInMenuBar", "statusFolder", "timeFormat"],
        }),
        "reclaim-ai" => Some(Spec {
            key: "notifications",
            account: &["apiToken"],
            display: &["apiUrl", "upcomingEventsCount", "showNowEvent"],
        }),
        _ => None,
    }
}

fn pick(prefs: &Value, names: &[&str]) -> Map<String, Value> {
    names
        .iter()
        .filter(|name| !prefs[**name].is_null())
        .map(|name| ((*name).to_owned(), prefs[*name].clone()))
        .collect()
}

pub fn is_menu(slug: &str, command: &str) -> bool {
    spec(slug).is_some_and(|spec| spec.key == command)
}

async fn build(slug: &str, prefs: &Value) -> Menu {
    match slug {
        "harvest" => harvest::menu(prefs).await,
        _ => reclaim_ai::menu(prefs).await,
    }
}

async fn show(ctx: &ExtensionContext, slug: &str, lease: &mut Lease) -> Result<(), String> {
    let mut menu = build(slug, &lease.prefs).await;
    menu.items.extend([
        json!({"id": "end", "kind": "separator", "title": ""}),
        json!({"id": "refresh", "title": "Refresh"}),
        json!({"id": "turn-off", "title": "Turn Off Menu"}),
    ]);
    let mut entry = json!({"resourceId": lease.key, "tooltip": shared::shorten(&menu.tooltip, 120),
                           "icon": "resources/icon.png", "items": menu.items});
    if !menu.title.is_empty() {
        entry["title"] = json!(shared::shorten(&menu.title, 60));
    }
    let reply = ctx.host("host.tray.set", entry).await?;
    if reply == false || reply["ok"] == false {
        return Err("Tezbar could not show the menu".into());
    }
    lease.targets = menu.targets;
    Ok(())
}

async fn activate(ctx: &ExtensionContext, slug: &str, prefs: &Value) -> Result<(), String> {
    let spec = spec(slug).ok_or("This extension has no menu")?;
    let mut current = LEASE.lock().await;
    let display = pick(prefs, spec.display);
    let mut all = display.clone();
    all.extend(pick(prefs, spec.account));
    let mut lease = Lease { key: spec.key, prefs: Value::Object(all), targets: HashMap::new() };
    show(ctx, slug, &mut lease).await?;
    let kept = ctx
        .host("host.background.retain", json!({"key": spec.key, "durable": true, "data": display}))
        .await;
    if kept.is_ok_and(|reply| reply["retained"] == true) {
        *current = Some(lease);
        return Ok(());
    }
    // Without the lease the menu would freeze: show nothing instead.
    let _ = ctx.host("host.tray.remove", json!({"resourceId": spec.key})).await;
    *current = None;
    Err("Tezbar could not keep the menu running. Try again.".into())
}

/// Keeps the menu current. It does nothing until the menu command has run.
pub fn start(ctx: &ExtensionContext, slug: &'static str) -> Result<(), String> {
    if spec(slug).is_none() {
        return Ok(());
    }
    let background = ctx.clone();
    ctx.spawn(async move {
        loop {
            tokio::select! {
                _ = tokio::time::sleep(EVERY) => {}
                _ = WAKE.notified() => {}
            }
            if let Some(lease) = LEASE.lock().await.as_mut() {
                // A failed update is tried again a minute later.
                let _ = show(&background, slug, lease).await;
            }
        }
    })
}

/// Something changed that the menu shows.
pub fn wake() {
    WAKE.notify_one();
}

/// After a restart the menu has no token until any command of the extension runs.
pub fn learn_account(slug: &str, prefs: &Value) {
    let Some(spec) = spec(slug) else { return };
    let account = pick(prefs, spec.account);
    // Busy means a refresh is running with an account it already has: do not wait for it.
    let Ok(mut current) = LEASE.try_lock() else { return };
    let Some(lease) = current.as_mut() else { return };
    if account.iter().any(|(name, value)| lease.prefs[name] != *value) {
        for (name, value) in account {
            lease.prefs[name] = value;
        }
        wake();
    }
}

pub async fn handle(ctx: &ExtensionContext, slug: &str, op: &str, payload: &Value) -> CoreResult {
    if op != shared::RUN {
        return Ok(sdk::unchanged());
    }
    activate(ctx, slug, &payload["preferences"]).await?;
    Ok(sdk::no_view(if cfg!(target_os = "macos") {
        "The menu is in the menu bar"
    } else {
        "The menu is in the system tray"
    }))
}

/// Tezbar restarted and hands back what `activate` stored.
pub async fn restored(ctx: &ExtensionContext, slug: &str, params: &Value) -> CoreResult {
    if params["key"].as_str().is_none_or(|key| !is_menu(slug, key)) {
        return Err("Unknown background key".into());
    }
    activate(ctx, slug, &params["data"]).await?;
    Ok(json!(true))
}

pub async fn clicked(ctx: &ExtensionContext, slug: &str, params: &Value) -> CoreResult {
    let mut current = LEASE.lock().await;
    let Some(lease) = current.as_mut().filter(|lease| params["resourceId"] == lease.key) else {
        return Err("Unknown menu".into());
    };
    let action = params["actionId"].as_str().unwrap_or_default();
    match action {
        "turn-off" => {
            ctx.host("host.background.release", json!({"key": lease.key})).await?;
            ctx.host("host.tray.remove", json!({"resourceId": lease.key})).await?;
            *current = None;
            return Ok(json!(true));
        }
        "refresh" => {}
        _ => {
            let Some((verb, data)) = lease.targets.get(action).cloned() else {
                return Ok(json!(true));
            };
            if verb == "open" {
                tezbar_port_kit::ui::open_url(ctx, data.as_str().unwrap_or_default()).await?;
                return Ok(json!(true));
            }
            let done = match slug {
                "harvest" => harvest::menu_action(&lease.prefs, &verb, &data).await,
                _ => reclaim_ai::menu_action(&lease.prefs, &verb, &data).await,
            };
            // Show the state the service is in now, also after a failure.
            let shown = show(ctx, slug, lease).await;
            done.and(shown)?;
            return Ok(json!(true));
        }
    }
    show(ctx, slug, lease).await?;
    Ok(json!(true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_menu_data_has_no_token() {
        for slug in ["harvest", "reclaim-ai"] {
            let spec = spec(slug).unwrap();
            let prefs = json!({"token": "s", "apiToken": "s", "accountID": "1", "showNowEvent": true,
                               "showTimerInMenuBar": false});
            let stored = pick(&prefs, spec.display);
            assert_eq!(stored.len(), 1, "{slug}: {stored:?}");
            assert!(!json!(stored).to_string().contains("\"s\""));
        }
        assert!(!is_menu("parcel", "menu-bar"));
    }
}
