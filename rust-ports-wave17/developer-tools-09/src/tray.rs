//! One menu bar item (notification area on Windows) that refreshes itself in the background.
//! After the accepted `data-02` and `developer-tools-03` lanes.
//!
//! The app does not pass preferences to background work, so they are kept in the extension's own
//! store. That file is readable, so the caller passes only what the menu needs and no keys.
use crate::kit::text;
use serde_json::{json, Value};
use std::{collections::HashMap, future::Future, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::sync::{Mutex, Notify};

const STORE: &str = "menu-bar";
/// The app takes 128 entries in all, everything inside submenus included.
const MOST: usize = 120;

#[derive(Debug, Clone, PartialEq)]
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

#[derive(Debug, Clone, Default, PartialEq)]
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

    pub fn action(&mut self, title: &str, data: Value) {
        self.add(title, Kind::Action(data));
    }

    pub fn submenu(&mut self, title: &str, menu: Menu) {
        self.add(title, Kind::Submenu(menu.entries));
    }

    /// The entries of the menu with everything inside submenus.
    pub fn lines_in_all(&self) -> usize {
        self.entries.iter().map(|(_, kind)| kind.size()).sum()
    }

    /// How many entries still fit.
    pub fn room(&self) -> usize {
        MOST.saturating_sub(self.lines_in_all())
    }

    /// A text for each entry, those of a submenu with its title in front.
    #[cfg(test)]
    pub fn lines(&self) -> Vec<String> {
        fn walk(entries: &[(String, Kind)], before: &str, out: &mut Vec<String>) {
            for (title, kind) in entries {
                out.push(format!("{before}{title}"));
                if let Kind::Submenu(inner) = kind {
                    walk(inner, &format!("{before}{title} > "), out);
                }
            }
        }
        let mut out = vec![];
        walk(&self.entries, "", &mut out);
        out
    }
}

/// What the menu shows. One process has at most one.
pub trait Source {
    /// Command name, tray resource and lease key.
    const KEY: &'static str;
    const NAME: &'static str;
    const EVERY: Duration;
    fn build(ctx: &ExtensionContext, preferences: &Value) -> impl Future<Output = Result<Menu, String>> + Send;
    /// A click on an own entry. The menu is drawn again after it.
    fn clicked(ctx: &ExtensionContext, preferences: &Value, data: &Value) -> impl Future<Output = Result<(), String>> + Send;
    /// The user removed the item: delete what was kept for it.
    fn forget(ctx: &ExtensionContext) -> impl Future<Output = Result<(), String>> + Send;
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

/// The entries as the app wants them. `actions` learns what each id does.
fn rows(entries: &[(String, Kind)], prefix: &str, actions: &mut HashMap<String, Value>) -> Vec<Value> {
    let row = |(index, (title, kind)): (usize, &(String, Kind))| {
        let id = format!("{prefix}-{index}");
        let mut item = json!({"id": id, "title": title});
        match kind {
            Kind::Label => item["kind"] = json!("section"),
            Kind::Separator => item["kind"] = json!("separator"),
            Kind::Command(name) => item["commandName"] = json!(name),
            Kind::Submenu(inner) => {
                item["kind"] = json!("submenu");
                item["items"] = json!(rows(inner, &id, actions));
            }
            Kind::Action(data) => {
                actions.insert(id, data.clone());
            }
        }
        item
    };
    entries.iter().enumerate().map(row).collect()
}

async fn draw(ctx: &ExtensionContext, key: &str, menu: Menu) -> Result<(), String> {
    let mut inner = TRAY.lock().await;
    if inner.preferences.is_none() || inner.shown.as_ref() == Some(&menu) {
        return Ok(());
    }
    // New ids for every drawing: a click on an outdated menu must not hit another entry.
    let drawn = inner.drawn + 1;
    let mut actions = HashMap::new();
    let items = rows(&menu.entries, &format!("m{drawn}"), &mut actions);
    let request = json!({
        "resourceId": key,
        "title": ui::clean_line(&menu.title, 180),
        "tooltip": ui::clean_line(&menu.tooltip, 240),
        "icon": "resources/icon.png",
        "items": items,
    });
    let reply = ctx.host("host.tray.set", request).await?;
    ui::checked(reply, "Tezbar could not show the item")?;
    inner.drawn = drawn;
    inner.actions = Some(actions);
    inner.shown = Some(menu);
    Ok(())
}

/// Entries that did not fit are dropped from the end, so that the last ones here always do.
fn finish(menu: &mut Menu) {
    let mut used = 0;
    menu.entries.retain(|(_, kind)| {
        used += kind.size();
        used <= MOST
    });
    menu.separator();
    menu.action("Refresh Now", json!({"tray": "refresh"}));
    menu.action("Extension Settings", json!({"tray": "settings"}));
    menu.action("Remove This Item", json!({"tray": "remove"}));
}

async fn refresh<S: Source>(ctx: &ExtensionContext) -> Result<(), String> {
    // One refresh at a time, so an older answer never replaces a newer one.
    static BUSY: Mutex<()> = Mutex::const_new(());
    let _one = BUSY.lock().await;
    let Some(preferences) = TRAY.lock().await.preferences.clone() else { return Ok(()) };
    let mut menu = S::build(ctx, &preferences).await.unwrap_or_else(|error| {
        let mut menu = Menu { tooltip: format!("{}: {error}", S::NAME), ..Menu::default() };
        menu.label(&error);
        menu
    });
    finish(&mut menu);
    draw(ctx, S::KEY, menu).await
}

/// Something the menu shows has changed.
pub fn wake() {
    WAKE.notify_one();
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
pub async fn enable<S: Source>(ctx: &ExtensionContext, preferences: Value) -> CoreResult {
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
        let _ = remove::<S>(ctx).await;
        return Err(error);
    }
    sdk::update_store(ctx, STORE, move |store| {
        *store = json!({"preferences": preferences});
        Ok(())
    })
    .await?;
    Ok(sdk::no_view(&format!("{} is now in the {}", S::NAME, if cfg!(windows) { "notification area" } else { "menu bar" })))
}

async fn remove<S: Source>(ctx: &ExtensionContext) -> Result<(), String> {
    let mut inner = TRAY.lock().await;
    let released = ctx.host("host.background.release", json!({"key": S::KEY})).await?;
    if released["retained"] == true {
        return Err("Tezbar could not remove the item. Try again.".into());
    }
    inner.preferences = None;
    inner.actions = None;
    let gone = ctx.host("host.tray.remove", json!({"resourceId": S::KEY})).await;
    inner.shown = None;
    drop(inner);
    S::forget(ctx).await?;
    sdk::update_store(ctx, STORE, |store| {
        *store = json!({});
        Ok(())
    })
    .await?;
    gone.map(|_| ())
}

/// The app restarted and hands the lease back.
pub async fn activate<S: Source>(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["key"] != S::KEY {
        return Err("Unknown background key".into());
    }
    retain(ctx, S::KEY).await?;
    let store = sdk::read_store(ctx, STORE).await?;
    let saved = &store["preferences"];
    TRAY.lock().await.preferences = Some(if saved.is_object() { saved.clone() } else { json!({}) });
    wake();
    Ok(json!(true))
}

pub async fn event<S: Source>(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    let (data, preferences) = {
        let inner = TRAY.lock().await;
        let wanted = inner.actions.as_ref().filter(|_| params["resourceId"] == S::KEY);
        let data = wanted.and_then(|actions| actions.get(text(params, "actionId")).cloned()).ok_or("That entry is no longer available")?;
        (data, inner.preferences.clone().unwrap_or_default())
    };
    match text(&data, "tray") {
        "refresh" => refresh::<S>(ctx).await?,
        "settings" => {
            crate::kit::open_settings(ctx).await?;
        }
        "remove" => remove::<S>(ctx).await?,
        _ => {
            let result = S::clicked(ctx, &preferences, &data).await;
            refresh::<S>(ctx).await?;
            result?;
        }
    }
    Ok(json!(true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_menu_keeps_its_last_entries() {
        let mut menu = Menu::default();
        for group in 0..40 {
            let mut inner = Menu::default();
            for entry in 0..4 {
                inner.action(&format!("Действие {entry}"), json!([group, entry]));
            }
            menu.submenu(&format!("Group {group}"), inner);
        }
        assert_eq!(menu.room(), 0);
        finish(&mut menu);
        assert_eq!((menu.entries.len(), menu.lines().len()), (24 + 4, 124));
        let mut actions = HashMap::new();
        let items = rows(&menu.entries, "m1", &mut actions);
        assert_eq!((&actions["m1-3-2"], &items[3]["items"][2]["title"]), (&json!([3, 2]), &json!("Действие 2")));
        assert_eq!(items[27]["title"], "Remove This Item");
    }
}
