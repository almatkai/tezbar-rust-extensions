//! One menu bar item (notification area on Windows) that refreshes itself in the background.
//!
//! The app does not pass preferences to background work. They can hold tokens, so they are kept
//! where only this user can read them.
use crate::{kit::{self, text}, secrets};
use serde_json::{json, Value};
use std::{collections::HashMap, future::Future, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::sync::{Mutex, Notify};

const STORE: &str = "menu-bar";

#[derive(Clone, PartialEq)]
enum Kind {
    Label,
    Separator,
    Action(Value, bool),
}

#[derive(Clone, Default, PartialEq)]
pub struct Menu {
    pub title: String,
    pub tooltip: String,
    entries: Vec<(String, Kind)>,
}

impl Menu {
    pub fn named(title: &str, tooltip: &str) -> Self {
        Self { title: title.into(), tooltip: tooltip.into(), entries: vec![] }
    }

    fn add(&mut self, title: &str, kind: Kind) {
        // The app takes 128 entries; four belong to every menu.
        if self.entries.len() < 120 {
            let title = ui::clean_line(title, 240);
            self.entries.push((if title.is_empty() { "-".into() } else { title }, kind));
        }
    }

    pub fn label(&mut self, title: &str) {
        self.add(title, Kind::Label);
    }

    pub fn separator(&mut self) {
        self.add("", Kind::Separator);
    }

    pub fn action(&mut self, title: &str, data: Value) {
        self.add(title, Kind::Action(data, false));
    }

    /// An entry with a mark in front when `on`.
    pub fn switch(&mut self, title: &str, on: bool, data: Value) {
        self.add(title, Kind::Action(data, on));
    }
}

/// What the menu shows. One process has at most one.
pub trait Source {
    /// Tray resource and lease key.
    const KEY: &'static str;
    const NAME: &'static str;
    const EVERY: Duration;
    fn build(ctx: &ExtensionContext, preferences: &Value) -> impl Future<Output = Result<Menu, String>> + Send;
    /// A click on an own entry. The menu is built again afterwards.
    fn clicked(ctx: &ExtensionContext, preferences: &Value, data: &Value) -> impl Future<Output = Result<(), String>> + Send;
}

struct Inner {
    /// Set while the item is wanted.
    preferences: Option<Value>,
    shown: Option<Menu>,
    actions: Option<HashMap<String, Value>>,
    drawn: u64,
}

static TRAY: Mutex<Inner> = Mutex::const_new(Inner { preferences: None, shown: None, actions: None, drawn: 0 });
static WAKE: Notify = Notify::const_new();

async fn draw(ctx: &ExtensionContext, key: &str, menu: Menu) -> Result<(), String> {
    let mut inner = TRAY.lock().await;
    if inner.preferences.is_none() || inner.shown.as_ref() == Some(&menu) {
        return Ok(());
    }
    // New ids for every drawing: a click on an outdated menu must not hit another entry.
    let drawn = inner.drawn + 1;
    let mut actions = HashMap::new();
    let entry = |(index, (title, kind)): (usize, &(String, Kind))| {
        let id = format!("m{drawn}-{index}");
        match kind {
            Kind::Label => json!({"id": id, "title": title, "kind": "section"}),
            Kind::Separator => json!({"id": id, "title": title, "kind": "separator"}),
            Kind::Action(data, on) => {
                actions.insert(id.clone(), data.clone());
                json!({"id": id, "title": title, "checked": on})
            }
        }
    };
    let items: Vec<Value> = menu.entries.iter().enumerate().map(entry).collect();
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
    let Some(preferences) = TRAY.lock().await.preferences.clone() else { return Ok(()) };
    let mut menu = S::build(ctx, &preferences).await.unwrap_or_else(|error| {
        let mut menu = Menu::named("⚠", &format!("{}: {error}", S::NAME));
        menu.label(&error);
        menu
    });
    menu.separator();
    menu.action("Refresh Now", json!({"tray": "refresh"}));
    menu.action("Open Settings", json!({"tray": "settings"}));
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

/// Something the menu shows has changed.
pub fn wake() {
    WAKE.notify_one();
}

async fn retain(ctx: &ExtensionContext, key: &str) -> Result<(), String> {
    let reply = ctx.host("host.background.retain", json!({"key": key, "durable": true, "data": {}})).await?;
    if reply["retained"] == true { Ok(()) } else { Err("Tezbar could not keep the item running. Try again.".into()) }
}

/// The user ran the command: show the item now and keep it.
pub async fn enable<S: Source>(ctx: &ExtensionContext, preferences: Value) -> CoreResult {
    {
        let mut inner = TRAY.lock().await;
        inner.preferences = Some(preferences.clone());
        inner.shown = None;
    }
    let kept = secrets::save(ctx, STORE, json!({"preferences": preferences})).await;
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
    Ok(sdk::no_view(&format!("{} is now in the {place}", S::NAME)))
}

/// Takes the item away and forgets the preferences.
pub async fn remove(ctx: &ExtensionContext, key: &str) -> Result<(), String> {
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
    secrets::save(ctx, STORE, json!({})).await?;
    gone.map(|_| ())
}

/// The app restarted and hands the lease back.
pub async fn activate<S: Source>(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["key"] != S::KEY {
        return Err("Unknown background key".into());
    }
    retain(ctx, S::KEY).await?;
    let store = secrets::load(ctx, STORE).await?;
    let saved = &store["preferences"];
    TRAY.lock().await.preferences = Some(if saved.is_object() { saved.clone() } else { json!({}) });
    wake();
    Ok(json!(true))
}

pub async fn event<S: Source>(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    let (data, preferences) = {
        let inner = TRAY.lock().await;
        let found = || inner.actions.as_ref()?.get(text(params, "actionId")).cloned();
        let data = (params["resourceId"] == S::KEY).then(found).flatten().ok_or("That entry is no longer available")?;
        (data, inner.preferences.clone().unwrap_or_default())
    };
    match text(&data, "tray") {
        "refresh" => refresh::<S>(ctx).await?,
        "settings" => kit::open_settings(ctx).await.map(|_| ())?,
        "remove" => remove(ctx, S::KEY).await?,
        _ => {
            S::clicked(ctx, &preferences, &data).await?;
            wake();
        }
    }
    Ok(json!(true))
}
