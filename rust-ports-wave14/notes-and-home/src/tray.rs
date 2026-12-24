//! The menus of Shiori and Mastodon. One process serves one extension, so there is one menu
//! at most. What the menu needs after a restart is in the system's vault; Tezbar itself only
//! remembers that the menu is on.
use crate::{mastodon, shared, shiori_sh, vault};
use serde_json::{json, Value};
use std::{collections::HashMap, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::sync::{Mutex, Notify};

const EVERY: Duration = Duration::from_secs(300);
const VAULT: &str = "menu";

/// What the extension wants to show.
pub struct Menu {
    /// Beside the icon. Windows does not show it.
    pub title: String,
    pub tooltip: String,
    pub items: Vec<Value>,
    /// Verb and data behind the ids of clickable items.
    pub targets: HashMap<String, (String, Value)>,
}

impl Menu {
    pub fn new(title: &str, tooltip: &str) -> Self {
        Self { title: title.into(), tooltip: tooltip.into(), items: vec![], targets: HashMap::new() }
    }

    pub fn text(&mut self, text: &str) {
        let id = format!("text-{}", self.items.len());
        self.items.push(json!({"id": id, "title": shared::line_or(text, 90, " "), "enabled": false}));
    }

    pub fn item(&mut self, title: &str, verb: &str, data: Value) {
        let id = format!("item-{}", self.items.len());
        self.items.push(json!({"id": id, "title": shared::line_or(title, 90, "Untitled")}));
        self.targets.insert(id, (verb.into(), data));
    }

    pub fn separator(&mut self) {
        let id = format!("line-{}", self.items.len());
        self.items.push(json!({"id": id, "kind": "separator", "title": ""}));
    }
}

struct Lease {
    key: &'static str,
    prefs: Value,
    targets: HashMap<String, (String, Value)>,
}

static LEASE: Mutex<Option<Lease>> = Mutex::const_new(None);
static WAKE: Notify = Notify::const_new();

/// The menu command of an extension and the preferences its menu uses.
fn spec(slug: &str) -> Option<(&'static str, &'static [&'static str])> {
    match slug {
        "shiori-sh" => Some(("menu-bar", &["apiKey"])),
        "mastodon" => Some(("menu-bar-notifications", &["instance", "openNotificationWith"])),
        _ => None,
    }
}

pub fn is_menu(slug: &str, command: &str) -> bool {
    spec(slug).is_some_and(|(key, _)| key == command)
}

fn pick(prefs: &Value, names: &[&str]) -> Value {
    names.iter().filter(|name| !prefs[**name].is_null()).map(|name| ((*name).to_owned(), prefs[*name].clone())).collect()
}

async fn show(ctx: &ExtensionContext, slug: &str, lease: &mut Lease) -> Result<(), String> {
    let mut menu = match slug {
        "shiori-sh" => shiori_sh::menu(&lease.prefs).await,
        _ => mastodon::menu(ctx, &lease.prefs).await,
    };
    menu.items.extend([
        json!({"id": "end", "kind": "separator", "title": ""}),
        json!({"id": "refresh", "title": "Refresh"}),
        json!({"id": "turn-off", "title": "Turn Off Menu"}),
    ]);
    let mut entry = json!({"resourceId": lease.key, "tooltip": shared::clip(&menu.tooltip, 110),
                           "icon": "resources/icon.png", "items": menu.items});
    if !menu.title.is_empty() {
        entry["title"] = json!(menu.title);
    }
    ui::checked(ctx.host("host.tray.set", entry).await?, "Tezbar could not show the menu")?;
    lease.targets = menu.targets;
    Ok(())
}

async fn activate(ctx: &ExtensionContext, slug: &str, prefs: Value) -> Result<(), String> {
    let (key, _) = spec(slug).ok_or("This extension has no menu")?;
    let mut current = LEASE.lock().await;
    let mut lease = Lease { key, prefs, targets: HashMap::new() };
    show(ctx, slug, &mut lease).await?;
    let kept = ctx.host("host.background.retain", json!({"key": key, "durable": true, "data": {}})).await;
    if kept.is_ok_and(|reply| reply["retained"] == true) {
        *current = Some(lease);
        return Ok(());
    }
    // Without the lease the menu would freeze: show nothing instead.
    let _ = ctx.host("host.tray.remove", json!({"resourceId": key})).await;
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
                // A failed update is tried again at the next turn.
                let _ = show(&background, slug, lease).await;
            }
        }
    })
}

/// Something changed that the menu shows.
pub fn wake() {
    WAKE.notify_one();
}

/// A key changed in the settings reaches the menu with the next command that runs.
pub async fn learn(ctx: &ExtensionContext, slug: &str, prefs: &Value) {
    let Some((_, names)) = spec(slug) else { return };
    // Busy means the menu is being redrawn: do not wait for it.
    let Ok(mut current) = LEASE.try_lock() else { return };
    let Some(lease) = current.as_mut() else { return };
    let mut fresh = lease.prefs.clone();
    for (name, value) in pick(prefs, names).as_object().into_iter().flatten() {
        fresh[name] = value.clone();
    }
    if fresh != lease.prefs && vault::save(ctx, VAULT, fresh.clone()).await.is_ok() {
        lease.prefs = fresh;
        wake();
    }
}

pub async fn handle(ctx: &ExtensionContext, slug: &str, op: &str, payload: &Value) -> CoreResult {
    if op != shared::RUN {
        return Ok(sdk::unchanged());
    }
    let (_, names) = spec(slug).ok_or("This extension has no menu")?;
    let prefs = pick(&payload["preferences"], names);
    match slug {
        "shiori-sh" => shiori_sh::ready(&prefs)?,
        _ => mastodon::ready(ctx, &prefs).await?,
    }
    vault::save(ctx, VAULT, prefs.clone()).await?;
    activate(ctx, slug, prefs).await?;
    Ok(sdk::no_view(if cfg!(target_os = "macos") { "The menu is in the menu bar" } else { "The menu is in the system tray" }))
}

/// Tezbar restarted while the menu was on.
pub async fn restored(ctx: &ExtensionContext, slug: &str, params: &Value) -> CoreResult {
    if params["key"].as_str().is_none_or(|key| !is_menu(slug, key)) {
        return Err("Unknown background key".into());
    }
    let prefs = vault::load(ctx, VAULT).await?;
    activate(ctx, slug, prefs).await?;
    Ok(json!(true))
}

pub async fn clicked(ctx: &ExtensionContext, slug: &str, params: &Value) -> CoreResult {
    let mut current = LEASE.lock().await;
    let Some(lease) = current.as_mut().filter(|lease| params["resourceId"] == lease.key) else {
        return Err("Unknown menu".into());
    };
    let action = params["actionId"].as_str().unwrap_or_default();
    if action == "turn-off" {
        ctx.host("host.background.release", json!({"key": lease.key})).await?;
        ctx.host("host.tray.remove", json!({"resourceId": lease.key})).await?;
        *current = None;
        vault::clear(ctx, VAULT).await?;
        return Ok(json!(true));
    }
    if action != "refresh" {
        let Some((verb, data)) = lease.targets.get(action).cloned() else { return Ok(json!(true)) };
        let link = data.as_str().unwrap_or_default();
        if verb == "open" {
            match lease.prefs["openNotificationWith"]["path"].as_str().filter(|path| !path.is_empty()) {
                Some(app) => {
                    let link = tezbar_port_kit::web::safe_link(link).ok_or("That link cannot be opened")?;
                    ctx.host("host.shell.openWithApp", json!({"path": link, "appPath": app})).await?;
                }
                None => {
                    ui::open_url(ctx, link).await?;
                }
            }
            return Ok(json!(true));
        }
        if verb == "dismiss" {
            mastodon::dismiss(ctx, &lease.prefs).await?;
        }
    }
    show(ctx, slug, lease).await?;
    Ok(json!(true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_menu_uses_only_its_own_preferences() {
        let (_, names) = spec("shiori-sh").unwrap();
        assert_eq!(pick(&json!({"apiKey": "k", "other": 1}), names), json!({"apiKey": "k"}));
        assert_eq!(pick(&Value::Null, names), json!({}));
        assert!(is_menu("mastodon", "menu-bar-notifications") && !is_menu("twos", "menu-bar"));
    }

    #[test]
    fn every_item_has_its_own_id() {
        let mut menu = Menu::new("1", "t");
        menu.text(&"ю".repeat(5000));
        menu.item("🎉", "open", json!("https://example.com"));
        menu.separator();
        menu.item("", "open", Value::Null);
        let ids: std::collections::HashSet<_> = menu.items.iter().map(|i| i["id"].to_string()).collect();
        assert_eq!((ids.len(), menu.targets.len()), (4, 2));
        assert_eq!(menu.items[3]["title"], "Untitled");
        assert!(ui::text(&menu.items[0], "title").chars().count() <= 91);
    }
}
