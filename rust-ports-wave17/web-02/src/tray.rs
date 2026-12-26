//! One menu bar item (notification area on Windows) that refreshes itself in the background.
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
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::sync::{Mutex, Notify};

const VAULT: &str = "menu-bar";
/// The app allows 128 entries in all.
const MOST: usize = 120;

#[derive(Clone, PartialEq)]
enum Kind {
    Label,
    Separator,
    Command(&'static str),
    Action(Value),
    Submenu(Vec<(String, Kind)>),
}

impl Kind {
    fn size(&self) -> usize {
        match self {
            Kind::Submenu(entries) => 1 + entries.iter().map(|(_, kind)| kind.size()).sum::<usize>(),
            _ => 1,
        }
    }
}

#[derive(Clone, Default, PartialEq)]
pub struct Menu {
    pub title: String,
    pub tooltip: String,
    entries: Vec<(String, Kind)>,
}

impl Menu {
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

    /// Something the extension does itself.
    pub fn action(&mut self, title: &str, data: Value) {
        self.add(title, Kind::Action(data));
    }

    pub fn submenu(&mut self, title: &str, menu: Menu) {
        self.add(title, Kind::Submenu(menu.entries));
    }

    /// Drops the last entries, so that at most `rows` remain with everything inside submenus.
    pub fn limit(&mut self, rows: usize) {
        let mut used = 0;
        self.entries.retain(|(_, kind)| {
            used += kind.size();
            used <= rows
        });
    }
}

/// The entries as the app wants them. `actions` learns what each id does.
fn rows(entries: &[(String, Kind)], prefix: &str, actions: &mut HashMap<String, Value>) -> Vec<Value> {
    let row = |(index, (title, kind)): (usize, &(String, Kind))| {
        let id = format!("{prefix}-{index}");
        match kind {
            Kind::Label => json!({"id": id, "title": title, "kind": "section"}),
            Kind::Separator => json!({"id": id, "title": title, "kind": "separator"}),
            Kind::Command(name) => json!({"id": id, "title": title, "commandName": name}),
            Kind::Submenu(inner) => json!({"id": id, "title": title, "kind": "submenu", "items": rows(inner, &id, actions)}),
            Kind::Action(data) => {
                actions.insert(id.clone(), data.clone());
                json!({"id": id, "title": title})
            }
        }
    };
    entries.iter().enumerate().map(row).collect()
}

/// What the menu shows. One process has at most one.
pub trait Source {
    /// Tray resource and lease key.
    const KEY: &'static str;
    const NAME: &'static str;
    const EVERY: Duration;
    fn build(ctx: &ExtensionContext, preferences: &Value) -> impl Future<Output = Result<Menu, String>> + Send;
    /// A click on an own entry. The answer is shown in the menu.
    fn clicked(ctx: &ExtensionContext, preferences: &Value, data: &Value) -> impl Future<Output = Result<String, String>> + Send;
}

struct Inner {
    /// Set while the item is wanted.
    preferences: Option<Value>,
    shown: Option<Menu>,
    actions: Option<HashMap<String, Value>>,
    /// How the last click ended.
    notice: String,
    drawn: u64,
}

static TRAY: Mutex<Inner> = Mutex::const_new(Inner { preferences: None, shown: None, actions: None, notice: String::new(), drawn: 0 });
static WAKE: Notify = Notify::const_new();
/// Held while a click is carried out, so that a second click cannot do the same thing again.
static CLICK: Mutex<()> = Mutex::const_new(());

async fn draw(ctx: &ExtensionContext, key: &str, menu: Menu) -> Result<(), String> {
    let mut inner = TRAY.lock().await;
    if inner.preferences.is_none() || inner.shown.as_ref() == Some(&menu) {
        return Ok(());
    }
    // New ids for every drawing: a click on an outdated menu must not hit another entry.
    let drawn = inner.drawn + 1;
    let mut actions = HashMap::new();
    let items = rows(&menu.entries, &format!("m{drawn}"), &mut actions);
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
    menu.limit(MOST);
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

/// The user ran the command: show the item now and keep it.
pub async fn enable<S: Source>(ctx: &ExtensionContext, preferences: Value) -> CoreResult {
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
    Ok(sdk::no_view(&format!("{} is now in the {place}", S::NAME)))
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

/// Carries out a click. It may wait for an answer of the user, and the app waits only two minutes
/// for a click, so the work goes on after the click was answered.
pub async fn event<S: Source + 'static>(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    let found = {
        let inner = TRAY.lock().await;
        let data = || inner.actions.as_ref()?.get(text(params, "actionId")).cloned();
        (params["resourceId"] == S::KEY).then(data).flatten().zip(inner.preferences.clone())
    };
    // An entry of an older drawing does nothing.
    let Some((data, preferences)) = found else { return Ok(json!(true)) };
    let background = ctx.clone();
    ctx.spawn(async move {
        let Ok(_one) = CLICK.try_lock() else { return };
        let said = match text(&data, "tray") {
            "refresh" => Ok(String::new()),
            "settings" => kit::open_settings(&background).await.map(|_| String::new()),
            "remove" => remove(&background, S::KEY).await.map(|()| String::new()),
            _ => S::clicked(&background, &preferences, &data).await,
        };
        TRAY.lock().await.notice = said.unwrap_or_else(|error| format!("⚠ {error}"));
        let _ = refresh::<S>(&background).await;
    })?;
    Ok(json!(true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn submenus_count_and_have_ids_of_their_own() {
        let mut menu = Menu::default();
        for session in 0..10 {
            let mut inner = Menu::default();
            for entry in 0..4 {
                inner.action(&format!("Действие {entry}"), json!([session, entry]));
            }
            menu.submenu(&format!("Session {session}"), inner);
        }
        menu.limit(23);
        assert_eq!(menu.entries.len(), 4);
        let mut actions = HashMap::new();
        let items = rows(&menu.entries, "m1", &mut actions);
        assert_eq!((items.len(), actions.len()), (4, 16));
        assert_eq!(actions["m1-3-2"], json!([3, 2]));
        assert_eq!(items[3]["items"][2]["title"], "Действие 2");
    }
}
