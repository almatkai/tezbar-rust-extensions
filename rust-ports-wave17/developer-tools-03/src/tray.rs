//! A menu-bar item that is redrawn at an interval and comes back after a restart.
//!
//! The app does not pass the settings to background work. They can hold a key, so they are kept in
//! protected storage of the system; the background lease itself holds nothing.
use crate::vault;
use serde_json::{json, Value};
use std::{collections::HashMap, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::sync::{Mutex, Notify};

const STORE: &str = "menu-bar";
/// The app allows 128 entries in all.
const MAX_ROWS: usize = 120;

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
    pub fn new(title: &str, tooltip: &str) -> Self {
        Self { title: title.into(), tooltip: tooltip.into(), entries: vec![] }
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

    pub fn link(&mut self, title: &str, address: &str) {
        self.add(title, Kind::Action(json!({"open": address})));
    }

    /// Something the extension does itself when the entry is chosen.
    pub fn action(&mut self, title: &str, data: Value) {
        self.add(title, Kind::Action(data));
    }

    pub fn submenu(&mut self, title: &str, menu: Menu) {
        self.add(title, Kind::Submenu(menu.entries));
    }

    /// Drops the last entries, so that at most `rows` remain with everything inside submenus.
    fn limit(&mut self, rows: usize) {
        let mut used = 0;
        self.entries.retain(|(_, kind)| {
            used += kind.size();
            used <= rows
        });
    }

    fn task(&mut self, title: &str, name: &str) {
        self.action(title, json!({"tray": name}));
    }
}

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

#[derive(Default)]
struct Inner {
    /// Set while the menu is wanted.
    preferences: Option<Value>,
    shown: Option<Menu>,
    actions: HashMap<String, Value>,
    drawn: u64,
}

#[derive(Default)]
pub struct Tray {
    inner: Mutex<Inner>,
    started: Notify,
}

impl Tray {
    pub async fn preferences(&self) -> Option<Value> {
        self.inner.lock().await.preferences.clone()
    }

    /// Waits until the menu should be redrawn.
    pub async fn due(&self, every: Duration) {
        while self.preferences().await.is_none() {
            self.started.notified().await;
        }
        tokio::time::sleep(every).await;
    }

    async fn retain(&self, ctx: &ExtensionContext, key: &str) -> Result<(), String> {
        let reply = ctx.host("host.background.retain", json!({"key": key, "durable": true, "data": {}})).await?;
        if reply["retained"] != true {
            return Err("Tezbar could not keep the menu bar item running".into());
        }
        Ok(())
    }

    /// Shows the menu because the user asked for it; a failure is reported and leaves nothing.
    pub async fn enable(&self, ctx: &ExtensionContext, key: &str, preferences: Value, menu: Menu) -> CoreResult {
        self.inner.lock().await.preferences = Some(preferences.clone());
        let result = match self.draw(ctx, key, menu).await {
            Ok(()) => self.retain(ctx, key).await,
            failed => failed,
        };
        if let Err(error) = result {
            let _ = self.disable(ctx, key).await;
            return Err(error);
        }
        // Without the saved copy the item still works until the app restarts.
        let _ = vault::save(ctx, STORE, preferences).await;
        self.started.notify_one();
        Ok(sdk::no_view(if cfg!(windows) { "Added to the notification area" } else { "Added to the menu bar" }))
    }

    /// Continues after the app restarted. Drawing problems are retried at the next interval.
    pub async fn restore(&self, ctx: &ExtensionContext, key: &str) -> Result<(), String> {
        self.retain(ctx, key).await?;
        let saved = vault::load(ctx, STORE).await.unwrap_or(json!({}));
        self.inner.lock().await.preferences = Some(saved);
        self.started.notify_one();
        Ok(())
    }

    /// Another command ran, with settings that may be newer. `own` are settings only the menu has.
    pub async fn learn(&self, ctx: &ExtensionContext, preferences: &Value, own: &[&str]) {
        let Some(mut known) = self.preferences().await else { return };
        let old = known.clone();
        for (name, value) in preferences.as_object().into_iter().flatten() {
            if !own.contains(&name.as_str()) {
                known[name.as_str()] = value.clone();
            }
        }
        if known != old {
            self.inner.lock().await.preferences = Some(known.clone());
            let _ = vault::save(ctx, STORE, known).await;
        }
    }

    pub async fn disable(&self, ctx: &ExtensionContext, key: &str) -> CoreResult {
        let mut inner = self.inner.lock().await;
        inner.preferences = None;
        inner.shown = None;
        inner.actions.clear();
        let released = ctx.host("host.background.release", json!({"key": key})).await;
        ctx.host("host.tray.remove", json!({"resourceId": key})).await?;
        let _ = vault::clear(ctx, STORE).await;
        released
    }

    /// Draws the menu if it is wanted and differs from the one on screen.
    pub async fn draw(&self, ctx: &ExtensionContext, key: &str, mut menu: Menu) -> Result<(), String> {
        menu.limit(MAX_ROWS);
        menu.separator();
        menu.task("Refresh", "refresh");
        menu.task("Extension Settings", "settings");
        menu.task("Remove This Item", "hide");
        let mut inner = self.inner.lock().await;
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
        ui::checked(reply, "Tezbar could not show the menu bar item")?;
        inner.drawn = drawn;
        inner.actions = actions;
        inner.shown = Some(menu);
        Ok(())
    }

    pub async fn clicked(&self, key: &str, params: &Value) -> Result<Value, String> {
        let inner = self.inner.lock().await;
        (params["resourceId"] == key)
            .then(|| inner.actions.get(ui::text(params, "actionId")).cloned())
            .flatten()
            .ok_or_else(|| "That menu entry is no longer available".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn submenus_count_and_have_ids_of_their_own() {
        let mut menu = Menu::new("", "");
        for server in 0..10 {
            let mut inner = Menu::new("", "");
            for entry in 0..4 {
                inner.action(&format!("Действие {entry}"), json!([server, entry]));
            }
            menu.submenu(&format!("Server {server}"), inner);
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
