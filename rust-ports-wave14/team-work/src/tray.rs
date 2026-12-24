//! One menu bar item (notification area on Windows) that refreshes itself in the background.
//!
//! The app does not pass preferences to background work, so they are kept in memory and, where
//! the system offers it, in protected storage. The lease itself never holds a token.
use crate::{kit::text, vault};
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
    Command(&'static str),
    Action(Value),
    Group(Vec<(String, Value)>),
}

#[derive(Clone, Default, PartialEq)]
pub struct Menu {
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

    pub fn separator(&mut self) {
        self.add("", Kind::Separator);
    }

    /// Opens a view command of this extension.
    pub fn command(&mut self, title: &str, name: &'static str) {
        self.add(title, Kind::Command(name));
    }

    pub fn action(&mut self, title: &str, data: Value) {
        self.add(title, Kind::Action(data));
    }

    pub fn group(&mut self, title: &str, entries: Vec<(String, Value)>) {
        self.add(title, Kind::Group(entries));
    }
}

/// What the menu shows. One process has at most one.
pub trait Source {
    /// Command name, tray resource and lease key.
    const KEY: &'static str;
    const NAME: &'static str;
    const EVERY: Duration;
    /// `None` hides the item until there is something to show.
    fn build(ctx: &ExtensionContext, preferences: &Value) -> impl Future<Output = Result<Option<Menu>, String>> + Send;
    /// A click on an own entry. The menu is refreshed afterwards.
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

async fn draw(ctx: &ExtensionContext, key: &str, menu: Option<Menu>) -> Result<(), String> {
    let mut inner = TRAY.lock().await;
    if inner.preferences.is_none() || inner.shown == menu {
        return Ok(());
    }
    let Some(menu) = menu else {
        ui::checked(ctx.host("host.tray.remove", json!({"resourceId": key})).await?, "Tezbar could not hide the item")?;
        inner.shown = None;
        inner.actions = None;
        return Ok(());
    };
    // New ids for every drawing: a click on an outdated menu must not hit another entry.
    let drawn = inner.drawn + 1;
    let mut actions = HashMap::new();
    let items: Vec<Value> = menu
        .entries
        .iter()
        .enumerate()
        .map(|(index, (title, kind))| {
            let id = format!("m{drawn}-{index}");
            let mut item = json!({"id": id, "title": title});
            match kind {
                Kind::Label => item["kind"] = json!("section"),
                Kind::Separator => item["kind"] = json!("separator"),
                Kind::Command(name) => item["commandName"] = json!(name),
                Kind::Action(data) => {
                    actions.insert(id, data.clone());
                }
                Kind::Group(entries) => {
                    item["kind"] = json!("submenu");
                    let children = entries.iter().enumerate().map(|(n, (title, data))| {
                        let id = format!("{id}-{n}");
                        actions.insert(id.clone(), data.clone());
                        json!({"id": id, "title": ui::clean_line(title, 240)})
                    });
                    item["items"] = children.collect();
                }
            }
            item
        })
        .collect();
    let reply = ctx
        .host("host.tray.set", json!({
            "resourceId": key,
            "title": ui::clean_line(&menu.title, 180),
            "tooltip": ui::clean_line(&menu.tooltip, 240),
            "icon": "resources/icon.png",
            "items": items,
        }))
        .await?;
    ui::checked(reply, "Tezbar could not show the item")?;
    inner.drawn = drawn;
    inner.actions = Some(actions);
    inner.shown = Some(menu);
    Ok(())
}

fn footer(menu: &mut Menu) {
    menu.separator();
    menu.action("Refresh Now", json!({"tray": "refresh"}));
    menu.action("Open Settings", json!({"tray": "settings"}));
    menu.action("Remove This Item", json!({"tray": "remove"}));
}

async fn refresh<S: Source>(ctx: &ExtensionContext) -> Result<(), String> {
    // One refresh at a time, so an older answer never replaces a newer one.
    static BUSY: Mutex<()> = Mutex::const_new(());
    let _one = BUSY.lock().await;
    let Some(preferences) = TRAY.lock().await.preferences.clone() else { return Ok(()) };
    if preferences.as_object().is_none_or(|p| p.is_empty()) {
        // Back after a restart on a system where the token could not be kept.
        let mut menu = Menu::named(&format!("{}: not connected", S::NAME));
        menu.label(&format!("Run the {} command once to connect again", S::NAME));
        footer(&mut menu);
        return draw(ctx, S::KEY, Some(menu)).await;
    }
    let menu = match S::build(ctx, &preferences).await {
        Ok(None) => None,
        Ok(Some(mut menu)) => {
            footer(&mut menu);
            Some(menu)
        }
        Err(error) => {
            let mut menu = Menu::named(&format!("{}: {error}", S::NAME));
            menu.label(&error);
            footer(&mut menu);
            Some(menu)
        }
    };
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

async fn retain(ctx: &ExtensionContext, key: &str) -> Result<(), String> {
    let reply = ctx.host("host.background.retain", json!({"key": key, "durable": true, "data": {}})).await?;
    if reply["retained"] == true { Ok(()) } else { Err("Tezbar could not keep the item running. Try again.".into()) }
}

/// The user ran the command: show the item now and keep it.
pub async fn enable<S: Source>(ctx: &ExtensionContext, preferences: &Value) -> CoreResult {
    {
        let mut inner = TRAY.lock().await;
        inner.preferences = Some(preferences.clone());
        inner.shown = None;
    }
    let shown = match refresh::<S>(ctx).await {
        Ok(()) => retain(ctx, S::KEY).await,
        failed => failed,
    };
    if let Err(error) = shown {
        let _ = remove(ctx, S::KEY).await;
        return Err(error);
    }
    // Without the saved copy the item still works until the app restarts.
    let _ = vault::save(ctx, STORE, preferences.clone()).await;
    Ok(sdk::no_view(&format!(
        "{} {} in the {}",
        S::NAME,
        if TRAY.lock().await.shown.is_some() { "is now" } else { "will appear" },
        if cfg!(windows) { "notification area" } else { "menu bar" },
    )))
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
    vault::clear(ctx, STORE).await?;
    gone.map(|_| ())
}

/// The app restarted and hands the lease back.
pub async fn activate<S: Source>(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["key"] != S::KEY {
        return Err("Unknown background key".into());
    }
    retain(ctx, S::KEY).await?;
    let saved = vault::load(ctx, STORE).await.unwrap_or(json!({}));
    TRAY.lock().await.preferences = Some(saved);
    WAKE.notify_one();
    Ok(json!(true))
}

/// A command ran with preferences that may be newer than those of the item.
pub async fn learn(ctx: &ExtensionContext, preferences: &Value) {
    {
        let mut inner = TRAY.lock().await;
        if inner.preferences.as_ref().is_none_or(|old| old == preferences) {
            return;
        }
        inner.preferences = Some(preferences.clone());
    }
    let _ = vault::save(ctx, STORE, preferences.clone()).await;
    wake();
}

/// Something the menu shows was changed by another command.
pub fn wake() {
    WAKE.notify_one();
}

pub async fn event<S: Source>(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    let (data, preferences) = {
        let inner = TRAY.lock().await;
        let data = (params["resourceId"] == S::KEY)
            .then(|| inner.actions.as_ref()?.get(text(params, "actionId")).cloned())
            .flatten()
            .ok_or("That entry is no longer available")?;
        (data, inner.preferences.clone().unwrap_or(json!({})))
    };
    match text(&data, "tray") {
        "refresh" => refresh::<S>(ctx).await?,
        "settings" => {
            crate::kit::open_settings(ctx).await?;
        }
        "remove" => remove(ctx, S::KEY).await?,
        _ => {
            S::clicked(ctx, &preferences, &data).await?;
            WAKE.notify_one();
        }
    }
    Ok(json!(true))
}