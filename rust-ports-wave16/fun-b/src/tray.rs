//! One menu bar item (notification area on Windows) that refreshes itself in the background.
//! Follows `home-transport/src/tray.rs` of wave 15.
//!
//! The app does not pass preferences to background work, so they are kept in the extension's own
//! store. The extension that uses this has no secret among its preferences.
use serde_json::{json, Value};
use std::{collections::HashMap, future::Future, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, text};
use tokio::sync::{Mutex, Notify};

const STORE: &str = "menu-bar";

#[derive(Clone, PartialEq)]
enum Kind {
    Label,
    Separator,
    Action(Value),
}

#[derive(Clone, Default, PartialEq)]
pub struct Menu {
    /// Shown next to the icon on macOS. Windows shows only the tooltip.
    pub title: String,
    pub tooltip: String,
    entries: Vec<(String, Kind)>,
}

impl Menu {
    pub fn named(tooltip: &str) -> Self {
        Self { tooltip: tooltip.into(), ..Self::default() }
    }

    fn add(&mut self, title: &str, kind: Kind) {
        let title = ui::clean_line(title, 240);
        self.entries.push((if title.is_empty() { "-".into() } else { title }, kind));
    }

    pub fn label(&mut self, title: &str) {
        self.add(title, Kind::Label);
    }

    pub fn action(&mut self, title: &str, data: Value) {
        self.add(title, Kind::Action(data));
    }
}

/// What the menu shows. One process has at most one.
pub trait Source {
    /// Command name, tray resource and lease key.
    const KEY: &'static str;
    const NAME: &'static str;
    const EVERY: Duration;
    /// A problem is something to show in the menu, not a reason to have none.
    fn build(preferences: &Value, fresh: bool) -> impl Future<Output = Menu> + Send;
    fn clicked(ctx: &ExtensionContext, data: &Value) -> impl Future<Output = Result<(), String>> + Send;
}

struct Inner {
    /// Set while the item is wanted.
    preferences: Option<Value>,
    shown: Option<Menu>,
    actions: HashMap<String, Value>,
    drawn: u64,
}

static TRAY: Mutex<Option<Inner>> = Mutex::const_new(None);
static WAKE: Notify = Notify::const_new();

fn fresh_inner(preferences: Option<Value>) -> Inner {
    Inner { preferences, shown: None, actions: HashMap::new(), drawn: 0 }
}

async fn draw(ctx: &ExtensionContext, key: &str, menu: Menu) -> Result<(), String> {
    let mut guard = TRAY.lock().await;
    let Some(inner) = guard.as_mut().filter(|inner| inner.preferences.is_some() && inner.shown.as_ref() != Some(&menu)) else {
        return Ok(());
    };
    // New ids for every drawing: a click on an outdated menu must not hit another entry.
    let drawn = inner.drawn + 1;
    let mut actions = HashMap::new();
    let mut items = vec![];
    for (index, (title, kind)) in menu.entries.iter().enumerate() {
        let id = format!("m{drawn}-{index}");
        let mut item = json!({"id": id, "title": title});
        match kind {
            Kind::Label => item["kind"] = json!("section"),
            Kind::Separator => item["kind"] = json!("separator"),
            Kind::Action(data) => {
                actions.insert(id, data.clone());
            }
        }
        items.push(item);
    }
    let request = json!({
        "resourceId": key,
        "title": ui::clean_line(&menu.title, 180),
        "tooltip": ui::clean_line(&menu.tooltip, 240),
        "icon": "resources/icon.png",
        "items": items,
    });
    ui::checked(ctx.host("host.tray.set", request).await?, "Tezbar could not show the menu")?;
    inner.drawn = drawn;
    inner.actions = actions;
    inner.shown = Some(menu);
    Ok(())
}

async fn refresh<S: Source>(ctx: &ExtensionContext, fresh: bool) -> Result<(), String> {
    // One refresh at a time, so an older answer never replaces a newer one.
    static BUSY: Mutex<()> = Mutex::const_new(());
    let _one = BUSY.lock().await;
    let Some(preferences) = TRAY.lock().await.as_ref().and_then(|inner| inner.preferences.clone()) else { return Ok(()) };
    let mut menu = S::build(&preferences, fresh).await;
    menu.add("", Kind::Separator);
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
            let _ = refresh::<S>(&background, true).await;
        }
    })
}

async fn retain(ctx: &ExtensionContext, key: &str) -> Result<(), String> {
    let reply = ctx.host("host.background.retain", json!({"key": key, "durable": true, "data": {}})).await?;
    if reply["retained"] == true { Ok(()) } else { Err("Tezbar could not keep the menu running. Try again.".into()) }
}

/// The user ran the command: show the item now and keep it.
pub async fn enable<S: Source>(ctx: &ExtensionContext, preferences: &Value) -> CoreResult {
    {
        let mut guard = TRAY.lock().await;
        let inner = guard.get_or_insert_with(|| fresh_inner(None));
        inner.preferences = Some(preferences.clone());
        inner.shown = None;
    }
    let shown = match refresh::<S>(ctx, false).await {
        Ok(()) => retain(ctx, S::KEY).await,
        failed => failed,
    };
    if let Err(error) = shown {
        // Without the lease the menu would freeze: show nothing instead.
        let _ = remove(ctx, S::KEY).await;
        return Err(error);
    }
    let kept = preferences.clone();
    let saved = sdk::update_store(ctx, STORE, move |store| {
        *store = json!({"preferences": kept});
        Ok(())
    })
    .await;
    let place = if cfg!(windows) { "notification area" } else { "menu bar" };
    Ok(sdk::no_view(&match saved {
        Ok(_) => format!("{} is now in the {place}", S::NAME),
        Err(_) => format!("{} is now in the {place}, but its settings will be lost after a restart", S::NAME),
    }))
}

/// Gives the lease back first. If that fails the item stays, so it can be tried again.
async fn remove(ctx: &ExtensionContext, key: &str) -> Result<(), String> {
    let mut guard = TRAY.lock().await;
    let released = ctx.host("host.background.release", json!({"key": key})).await?;
    if released["retained"] == true {
        return Err("Tezbar could not remove the menu. Try again.".into());
    }
    if let Some(inner) = guard.as_mut() {
        inner.preferences = None;
        inner.shown = None;
        inner.actions.clear();
    }
    let gone = ctx.host("host.tray.remove", json!({"resourceId": key})).await;
    drop(guard);
    sdk::update_store(ctx, STORE, |store| {
        *store = json!({});
        Ok(())
    })
    .await?;
    ui::checked(gone?, "Tezbar could not remove the menu. Try again.").map(|_| ())
}

/// The app restarted and hands the lease back.
pub async fn activate<S: Source>(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["key"] != S::KEY {
        return Err("Unknown background key".into());
    }
    retain(ctx, S::KEY).await?;
    let store = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let saved = store["preferences"].clone();
    *TRAY.lock().await = Some(fresh_inner(Some(if saved.is_object() { saved } else { json!({}) })));
    WAKE.notify_one();
    Ok(json!(true))
}

pub async fn event<S: Source>(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    let data = {
        let guard = TRAY.lock().await;
        let inner = guard.as_ref().filter(|_| params["resourceId"] == S::KEY);
        inner.and_then(|inner| inner.actions.get(text(params, "actionId")).cloned()).ok_or("That entry is no longer available")?
    };
    match text(&data, "tray") {
        "refresh" => refresh::<S>(ctx, true).await?,
        "settings" => {
            crate::shared::open_settings(ctx).await?;
        }
        "remove" => remove(ctx, S::KEY).await?,
        _ => S::clicked(ctx, &data).await?,
    }
    Ok(json!(true))
}
