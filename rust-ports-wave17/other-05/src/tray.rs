//! One menu bar item (notification area on Windows) that refreshes itself in the background. From
//! the accepted lane `web-02`.
//!
//! The app passes no preferences to background work. The menu needs a key, so what it needs is kept
//! in protected storage of the system; the lease of the app holds nothing.
//!
//! The app ends the whole extension when a click answers with an error, so a click always answers
//! well and a failure is shown in the menu itself.
use crate::{
    kit::{self, text},
    secrets,
};
use serde_json::{json, Value};
use std::{collections::HashMap, future::Future, time::Duration};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::sync::{Mutex, Notify};

const VAULT: &str = "menu-bar";
/// The app allows 128 entries in all.
const MOST: usize = 120;

#[derive(Clone, Default, PartialEq)]
pub struct Menu {
    pub title: String,
    pub tooltip: String,
    /// The entry as the app wants it, without its id, and what a click on it does.
    entries: Vec<(Value, Option<Value>)>,
}

impl Menu {
    fn add(&mut self, title: &str, mut entry: Value, action: Option<Value>) {
        let title = ui::clean_line(title, 240);
        entry["title"] = json!(if title.is_empty() { "-" } else { &title });
        self.entries.push((entry, action));
    }

    pub fn label(&mut self, title: &str) {
        self.add(title, json!({"kind": "section"}), None);
    }

    pub fn separator(&mut self) {
        self.add("", json!({"kind": "separator"}), None);
    }

    /// Something the extension does itself.
    pub fn action(&mut self, title: &str, data: Value) {
        self.add(title, json!({}), Some(data));
    }

    /// One of several values, with a mark at the chosen one.
    pub fn choice(&mut self, title: &str, chosen: bool, data: Value) {
        self.add(title, json!({"checked": chosen}), Some(data));
    }
}

/// What the menu shows. One process has at most one.
pub trait Source {
    /// Tray resource and lease key.
    const KEY: &'static str;
    const NAME: &'static str;
    const EVERY: Duration;
    fn build(ctx: &ExtensionContext, preferences: &Value) -> impl Future<Output = Result<Menu, String>> + Send;
    /// A click on an own entry.
    fn clicked(ctx: &ExtensionContext, data: &Value) -> impl Future<Output = Result<(), String>> + Send;
}

struct Inner {
    /// Set while the item is wanted.
    preferences: Option<Value>,
    shown: Option<Menu>,
    actions: Option<HashMap<String, Value>>,
    /// What went wrong with the last click.
    notice: String,
    drawn: u64,
}

static TRAY: Mutex<Inner> = Mutex::const_new(Inner { preferences: None, shown: None, actions: None, notice: String::new(), drawn: 0 });
static WAKE: Notify = Notify::const_new();

async fn draw(ctx: &ExtensionContext, key: &str, menu: Menu) -> Result<(), String> {
    let mut inner = TRAY.lock().await;
    if inner.preferences.is_none() || inner.shown.as_ref() == Some(&menu) {
        return Ok(());
    }
    // New ids for every drawing: a click on an outdated menu must not hit another entry.
    let drawn = inner.drawn + 1;
    let (mut items, mut actions) = (vec![], HashMap::new());
    for (index, (entry, action)) in menu.entries.iter().enumerate() {
        let id = format!("m{drawn}-{index}");
        let mut item = entry.clone();
        item["id"] = json!(id);
        items.push(item);
        if let Some(data) = action {
            actions.insert(id, data.clone());
        }
    }
    let item = json!({
        "resourceId": key,
        "title": ui::clean_line(&menu.title, 180),
        "tooltip": ui::clean_line(&menu.tooltip, 240),
        "icon": "resources/icon.png",
        "items": items,
    });
    ui::checked(ctx.host("host.tray.set", item).await?, "Tezbar could not show the item")?;
    inner.drawn = drawn;
    inner.actions = Some(actions);
    inner.shown = Some(menu);
    Ok(())
}

async fn refresh<S: Source>(ctx: &ExtensionContext) -> Result<(), String> {
    // One refresh at a time, so an older answer never replaces a newer one.
    static BUSY: Mutex<()> = Mutex::const_new(());
    let _one = BUSY.lock().await;
    let (preferences, notice) = {
        let inner = TRAY.lock().await;
        let Some(preferences) = inner.preferences.clone() else { return Ok(()) };
        (preferences, inner.notice.clone())
    };
    let built = S::build(ctx, &preferences).await.unwrap_or_else(|error| {
        let mut menu = Menu { title: "⚠".into(), tooltip: format!("{}: {error}", S::NAME), ..Menu::default() };
        menu.label(&error);
        menu
    });
    let mut menu = Menu { title: built.title, tooltip: built.tooltip, ..Menu::default() };
    if !notice.is_empty() {
        menu.label(&notice);
        menu.separator();
    }
    menu.entries.extend(built.entries);
    menu.entries.truncate(MOST);
    menu.separator();
    menu.action("Refresh Now", json!({"tray": "refresh"}));
    menu.action("Extension Settings", json!({"tray": "settings"}));
    menu.action("Remove This Item", json!({"tray": "remove"}));
    draw(ctx, S::KEY, menu).await
}

/// Starts the refresh loop. It does nothing until the item is wanted.
pub fn start<S: Source + 'static>(ctx: &ExtensionContext) -> Result<(), String> {
    let background = ctx.clone();
    ctx.spawn(async move {
        loop {
            tokio::select! {
                _ = tokio::time::sleep(S::EVERY) => {}
                _ = WAKE.notified() => {}
            }
            // A failure to draw is retried on the next round.
            let _ = refresh::<S>(&background).await;
        }
    })
}

/// Something changed that the menu shows.
pub fn wake() {
    WAKE.notify_one();
}

/// Another command ran and may know newer settings.
pub async fn learn(ctx: &ExtensionContext, preferences: Value) {
    let mut inner = TRAY.lock().await;
    if inner.preferences.as_ref().is_some_and(|known| *known != preferences) {
        inner.preferences = Some(preferences.clone());
        drop(inner);
        // Without the copy the menu works until the app restarts.
        let _ = secrets::save(ctx, VAULT, preferences).await;
        wake();
    }
}

async fn retain(ctx: &ExtensionContext, key: &str) -> Result<(), String> {
    let reply = ctx.host("host.background.retain", json!({"key": key, "durable": true, "data": {}})).await?;
    if reply["retained"] == true { Ok(()) } else { Err("Tezbar could not keep the item running. Try again.".into()) }
}

/// Shows the item now and keeps it. Answers with a message about it.
pub async fn enable<S: Source>(ctx: &ExtensionContext, preferences: Value) -> Result<String, String> {
    {
        let mut inner = TRAY.lock().await;
        inner.preferences = Some(preferences.clone());
        inner.shown = None;
        inner.notice.clear();
    }
    let kept = secrets::save(ctx, VAULT, preferences).await;
    let shown = match kept.and(refresh::<S>(ctx).await) {
        Ok(()) => retain(ctx, S::KEY).await,
        failed => failed,
    };
    if let Err(error) = shown {
        // The first problem is the one to tell about.
        let _ = remove(ctx, S::KEY).await;
        return Err(error);
    }
    let place = if cfg!(windows) { "notification area" } else { "menu bar" };
    Ok(format!("{} is now in the {place}", S::NAME))
}

async fn remove(ctx: &ExtensionContext, key: &str) -> Result<(), String> {
    let mut inner = TRAY.lock().await;
    let released = ctx.host("host.background.release", json!({"key": key})).await?;
    if released["retained"] == true {
        return Err("Tezbar could not remove the item. Try again.".into());
    }
    inner.preferences = None;
    inner.actions = None;
    let gone = ctx.host("host.tray.remove", json!({"resourceId": key})).await;
    inner.shown = None;
    drop(inner);
    secrets::remove(ctx, VAULT).await?;
    gone.map(|_| ())
}

/// The app restarted and hands the lease back.
pub async fn activate<S: Source>(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["key"] != S::KEY {
        return Err("Unknown background key".into());
    }
    retain(ctx, S::KEY).await?;
    // Settings that cannot be read are asked for in the menu.
    let saved = secrets::load(ctx, VAULT).await.unwrap_or(json!({}));
    TRAY.lock().await.preferences = Some(saved);
    wake();
    Ok(json!(true))
}

/// Carries out a click. The app waits only a while for a click, so the work goes on after the
/// click was answered.
pub async fn event<S: Source + 'static>(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    let found = {
        let inner = TRAY.lock().await;
        let data = || inner.actions.as_ref()?.get(text(params, "actionId")).cloned();
        (params["resourceId"] == S::KEY).then(data).flatten()
    };
    // An entry of an older drawing does nothing.
    let Some(data) = found else { return Ok(json!(true)) };
    let background = ctx.clone();
    ctx.spawn(async move {
        let result = match text(&data, "tray") {
            "refresh" => Ok(()),
            "settings" => kit::open_settings(&background).await.map(|_| ()),
            "remove" => remove(&background, S::KEY).await,
            _ => S::clicked(&background, &data).await,
        };
        TRAY.lock().await.notice = result.err().map(|error| format!("⚠ {error}")).unwrap_or_default();
        let _ = refresh::<S>(&background).await;
    })?;
    Ok(json!(true))
}
