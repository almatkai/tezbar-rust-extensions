//! A menu-bar item that is redrawn every minute and comes back after a restart.
use serde_json::{json, Value};
use std::{collections::HashMap, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::sync::{Mutex, Notify};

/// The app allows 128 entries in all.
pub const MAX_ROWS: usize = 100;

#[derive(Clone, PartialEq)]
enum Kind {
    Label,
    Separator,
    Command(&'static str),
    Action(Value, Option<bool>),
}

#[derive(Clone, Default, PartialEq)]
pub struct Menu {
    pub title: String,
    pub tooltip: String,
    entries: Vec<(String, Kind)>,
}

impl Menu {
    pub fn new(tooltip: &str) -> Self {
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
        self.add(title, Kind::Action(data, None));
    }

    pub fn checked(&mut self, title: &str, data: Value, checked: bool) {
        self.add(title, Kind::Action(data, Some(checked)));
    }

    pub fn settings(&mut self) {
        self.action("Extension Settings", json!({"tray": "settings"}));
    }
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

    /// Waits until the menu should be redrawn: just after the next full minute.
    pub async fn due(&self) {
        while self.preferences().await.is_none() {
            self.started.notified().await;
        }
        let into_minute = chrono::Utc::now().timestamp_millis().rem_euclid(60_000) as u64;
        tokio::time::sleep(Duration::from_millis(60_100 - into_minute)).await;
    }

    async fn retain(&self, ctx: &ExtensionContext, key: &str, preferences: &Value) -> Result<(), String> {
        let lease = json!({"key": key, "durable": true, "data": preferences});
        let reply = ctx.host("host.background.retain", lease).await?;
        if reply["retained"] != true {
            return Err("Tezbar could not keep the menu bar item running".into());
        }
        Ok(())
    }

    /// Shows the menu because the user asked for it; a failure is reported and leaves nothing.
    pub async fn enable(&self, ctx: &ExtensionContext, key: &str, preferences: Value, menu: Menu) -> CoreResult {
        self.inner.lock().await.preferences = Some(preferences.clone());
        let result = match self.draw(ctx, key, menu).await {
            Ok(()) => self.retain(ctx, key, &preferences).await,
            failed => failed,
        };
        if let Err(error) = result {
            let _ = self.disable(ctx, key).await;
            return Err(error);
        }
        self.started.notify_one();
        Ok(sdk::no_view(if cfg!(windows) {
            "Added to the notification area"
        } else {
            "Added to the menu bar"
        }))
    }

    /// Continues after the app restarted. Drawing problems are retried every minute.
    pub async fn restore(&self, ctx: &ExtensionContext, key: &str, preferences: Value) -> Result<(), String> {
        self.retain(ctx, key, &preferences).await?;
        self.inner.lock().await.preferences = Some(preferences);
        self.started.notify_one();
        Ok(())
    }

    /// Takes over changed settings.
    pub async fn adopt(&self, ctx: &ExtensionContext, key: &str, preferences: &Value) {
        let changed = self.preferences().await.is_some_and(|old| old != *preferences);
        if changed && preferences.is_object() && self.retain(ctx, key, preferences).await.is_ok() {
            self.inner.lock().await.preferences = Some(preferences.clone());
        }
    }

    pub async fn disable(&self, ctx: &ExtensionContext, key: &str) -> CoreResult {
        let mut inner = self.inner.lock().await;
        inner.preferences = None;
        inner.shown = None;
        inner.actions.clear();
        let released = ctx.host("host.background.release", json!({"key": key})).await;
        ctx.host("host.tray.remove", json!({"resourceId": key})).await?;
        released
    }

    /// Draws the menu if it is wanted and differs from the one on screen.
    pub async fn draw(&self, ctx: &ExtensionContext, key: &str, mut menu: Menu) -> Result<(), String> {
        menu.separator();
        menu.action("Remove This Item", json!({"tray": "hide"}));
        let mut inner = self.inner.lock().await;
        if inner.preferences.is_none() || inner.shown.as_ref() == Some(&menu) {
            return Ok(());
        }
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
                    Kind::Action(data, checked) => {
                        if let Some(checked) = checked {
                            item["checked"] = json!(checked);
                        }
                        actions.insert(id, data.clone());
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