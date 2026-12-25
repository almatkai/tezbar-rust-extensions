//! A menu-bar item that is redrawn every few minutes and comes back after a restart.
use serde_json::{json, Value};
use std::{collections::HashMap, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::sync::{Mutex, Notify};

#[derive(Clone, PartialEq)]
pub enum Entry {
    Label(String),
    Separator,
    /// Opens a view command of this extension.
    Command(String, &'static str),
    Action(String, Value),
    Submenu(String, Vec<Entry>),
}

#[derive(Clone, Default, PartialEq)]
pub struct Menu {
    pub title: String,
    pub tooltip: String,
    pub entries: Vec<Entry>,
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

fn title(raw: &str) -> String {
    let title = ui::clean_line(raw, 240);
    if title.is_empty() { "-".into() } else { title }
}

/// Turns entries into what the app expects and collects what each click means.
fn items(entries: &[Entry], prefix: &str, actions: &mut HashMap<String, Value>) -> Vec<Value> {
    let mut out = vec![];
    for (index, entry) in entries.iter().enumerate() {
        let id = format!("{prefix}-{index}");
        out.push(match entry {
            Entry::Label(text) => json!({"id": id, "title": title(text), "kind": "section"}),
            Entry::Separator => json!({"id": id, "title": "-", "kind": "separator"}),
            Entry::Command(text, name) => json!({"id": id, "title": title(text), "commandName": name}),
            Entry::Submenu(text, inner) => {
                let inner = items(inner, &id, actions);
                json!({"id": id, "title": title(text), "kind": "submenu", "items": inner})
            }
            Entry::Action(text, data) => {
                actions.insert(id.clone(), data.clone());
                json!({"id": id, "title": title(text)})
            }
        });
    }
    out
}

impl Tray {
    pub async fn preferences(&self) -> Option<Value> {
        self.inner.lock().await.preferences.clone()
    }

    /// Waits until the menu should be redrawn. `minutes` reads the pause from the settings.
    pub async fn due(&self, minutes: impl Fn(&Value) -> u64) {
        let preferences = loop {
            match self.preferences().await {
                Some(preferences) => break preferences,
                None => self.started.notified().await,
            }
        };
        tokio::time::sleep(Duration::from_secs(60 * minutes(&preferences))).await;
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

    /// Continues after the app restarted. Drawing problems are retried at the next turn.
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
    pub async fn draw(&self, ctx: &ExtensionContext, key: &str, menu: Menu) -> Result<(), String> {
        let mut inner = self.inner.lock().await;
        if inner.preferences.is_none() || inner.shown.as_ref() == Some(&menu) {
            return Ok(());
        }
        // New ids for every drawing: a click on an outdated menu must not hit another entry.
        let drawn = inner.drawn + 1;
        let mut actions = HashMap::new();
        let items = items(&menu.entries, &format!("m{drawn}"), &mut actions);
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
