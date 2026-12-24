//! One menu bar item (notification area on Windows) that refreshes itself in the background.
//!
//! The app does not hand the settings to background work. Settings with a password are kept
//! encrypted by `secrets`; harmless ones travel in the lease that the app returns after a restart.
use crate::{secrets, shared};
use serde_json::{json, Value};
use std::{collections::HashMap, future::Future, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::sync::{Mutex, Notify};

const SAVED: &str = "menu-bar";

#[derive(Clone, PartialEq)]
enum Kind {
    Label,
    Separator,
    Command(&'static str),
    Action(Value),
    Group(Vec<(String, Kind)>),
}

#[derive(Clone, Default, PartialEq)]
pub struct Menu {
    /// Shown beside the icon on macOS. Windows has only the tooltip.
    pub title: String,
    pub tooltip: String,
    entries: Vec<(String, Kind)>,
}

impl Menu {
    pub fn named(tooltip: &str) -> Self {
        Self { tooltip: tooltip.into(), ..Self::default() }
    }

    fn add(&mut self, title: &str, kind: Kind) {
        let title = shared::shorten(&ui::clean_line(title, 1000), 90);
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

    pub fn group(&mut self, title: &str, menu: Menu) {
        self.add(title, Kind::Group(menu.entries));
    }
}

/// What the menu shows. One process has at most one.
pub trait Source {
    /// Command name, tray resource and lease key.
    const KEY: &'static str;
    const NAME: &'static str;
    const EVERY: Duration;
    /// The settings contain a password.
    const PRIVATE: bool;
    /// There is something to set.
    const SETTINGS: bool;
    fn build(preferences: &Value) -> impl Future<Output = Result<Menu, String>> + Send;
    /// A click on an own entry. The menu is refreshed afterwards.
    fn clicked(ctx: &ExtensionContext, preferences: &Value, data: &Value) -> impl Future<Output = Result<(), String>> + Send;
}

struct Inner {
    /// Set while the item is wanted. `Null` when the settings were lost.
    preferences: Option<Value>,
    shown: Option<Menu>,
    actions: Option<HashMap<String, Value>>,
    drawn: u64,
}

static TRAY: Mutex<Inner> = Mutex::const_new(Inner { preferences: None, shown: None, actions: None, drawn: 0 });
static WAKE: Notify = Notify::const_new();

/// Something changed that the menu shows.
pub fn wake() {
    WAKE.notify_one();
}

fn items(prefix: &str, entries: &[(String, Kind)], actions: &mut HashMap<String, Value>) -> Vec<Value> {
    let item = |(index, (title, kind)): (usize, &(String, Kind))| {
        let id = format!("{prefix}-{index}");
        let mut item = json!({"id": id, "title": title});
        match kind {
            Kind::Label => item["kind"] = json!("section"),
            Kind::Separator => item["kind"] = json!("separator"),
            Kind::Command(name) => item["commandName"] = json!(name),
            Kind::Action(data) => {
                actions.insert(id, data.clone());
            }
            Kind::Group(inner) => {
                item["kind"] = json!("submenu");
                item["items"] = json!(items(&id, inner, actions));
            }
        }
        item
    };
    entries.iter().enumerate().map(item).collect()
}

async fn draw(ctx: &ExtensionContext, key: &str, menu: Menu) -> Result<(), String> {
    let mut inner = TRAY.lock().await;
    if inner.preferences.is_none() || inner.shown.as_ref() == Some(&menu) {
        return Ok(());
    }
    // New ids for every drawing: a click on an outdated menu must not hit another entry.
    let drawn = inner.drawn + 1;
    let mut actions = HashMap::new();
    let entries = items(&format!("m{drawn}"), &menu.entries, &mut actions);
    let reply = ctx
        .host("host.tray.set", json!({
            "resourceId": key,
            "title": ui::clean_line(&menu.title, 180),
            "tooltip": ui::clean_line(&menu.tooltip, 240),
            "icon": "resources/icon.png",
            "items": entries,
        }))
        .await?;
    ui::checked(reply, "Tezbar could not show the item")?;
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
    let mut menu = if preferences.is_null() {
        let mut menu = Menu::named(&format!("{}: not connected", S::NAME));
        menu.label(&format!("Run the {} command once to connect again", S::NAME));
        menu
    } else {
        S::build(&preferences).await.unwrap_or_else(|error| {
            let mut menu = Menu::named(&format!("{}: {error}", S::NAME));
            menu.label(&error);
            menu
        })
    };
    menu.separator();
    menu.action("Refresh Now", json!({"tray": "refresh"}));
    if S::SETTINGS {
        menu.action("Open Settings", json!({"tray": "settings"}));
    }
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

async fn retain<S: Source>(ctx: &ExtensionContext, preferences: &Value) -> Result<(), String> {
    let data = if S::PRIVATE { json!({}) } else { json!({"preferences": preferences}) };
    let reply = ctx.host("host.background.retain", json!({"key": S::KEY, "durable": true, "data": data})).await?;
    if reply["retained"] == true { Ok(()) } else { Err("Tezbar could not keep the item running. Try again.".into()) }
}

/// The user ran the command: show the item now and keep it.
pub async fn enable<S: Source>(ctx: &ExtensionContext, preferences: &Value) -> CoreResult {
    let preferences = if preferences.is_object() { preferences.clone() } else { json!({}) };
    {
        let mut inner = TRAY.lock().await;
        inner.preferences = Some(preferences.clone());
        inner.shown = None;
    }
    let shown = match refresh::<S>(ctx).await {
        Ok(()) => retain::<S>(ctx, &preferences).await,
        failed => failed,
    };
    if let Err(error) = shown {
        let _ = remove::<S>(ctx).await;
        return Err(error);
    }
    if S::PRIVATE {
        // Without a saved copy the item still works until the app restarts, and then says what to do.
        let _ = secrets::update(ctx, SAVED, move |saved| {
            *saved = json!({"preferences": preferences});
            Ok(())
        })
        .await;
    }
    let place = if cfg!(windows) { "notification area" } else { "menu bar" };
    Ok(sdk::no_view(&format!("{} is now in the {place}", S::NAME)))
}

async fn remove<S: Source>(ctx: &ExtensionContext) -> Result<(), String> {
    let mut inner = TRAY.lock().await;
    let released = ctx.host("host.background.release", json!({"key": S::KEY})).await?;
    if released["retained"] == true {
        return Err("Tezbar could not remove the item. Try again.".into());
    }
    inner.preferences = None;
    inner.actions = None;
    inner.shown = None;
    let gone = ctx.host("host.tray.remove", json!({"resourceId": S::KEY})).await;
    drop(inner);
    if S::PRIVATE {
        secrets::update(ctx, SAVED, |saved| {
            *saved = json!({});
            Ok(())
        })
        .await?;
    }
    gone.map(|_| ())
}

/// The app restarted and hands the lease back.
pub async fn activate<S: Source>(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["key"] != S::KEY {
        return Err("Unknown background key".into());
    }
    let saved = if S::PRIVATE {
        secrets::load(ctx, SAVED).await.unwrap_or_default()["preferences"].clone()
    } else {
        params["data"]["preferences"].clone()
    };
    retain::<S>(ctx, &saved).await?;
    TRAY.lock().await.preferences = Some(saved);
    wake();
    Ok(json!(true))
}

pub async fn event<S: Source>(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    let (data, preferences) = {
        let inner = TRAY.lock().await;
        let data = (params["resourceId"] == S::KEY)
            .then(|| inner.actions.as_ref()?.get(ui::text(params, "actionId")).cloned())
            .flatten()
            .ok_or("That entry is no longer available")?;
        (data, inner.preferences.clone().unwrap_or_default())
    };
    match ui::text(&data, "tray") {
        "refresh" => refresh::<S>(ctx).await?,
        "settings" => {
            shared::settings(ctx).await?;
        }
        "remove" => remove::<S>(ctx).await?,
        _ => {
            S::clicked(ctx, &preferences, &data).await?;
            wake();
        }
    }
    Ok(json!(true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_entries_get_their_own_ids() {
        let mut inner = Menu::default();
        inner.action("Открыть 🎉", json!(1));
        inner.command("More", "all-feeds");
        let mut menu = Menu::named("x");
        menu.label(&"д".repeat(400));
        menu.group("G", inner);
        menu.separator();
        let mut actions = HashMap::new();
        let shown = items("m1", &menu.entries, &mut actions);
        assert_eq!(shown[0]["title"].as_str().unwrap().chars().count(), 91);
        assert_eq!((&shown[1]["kind"], &shown[1]["items"][0]["id"]), (&json!("submenu"), &json!("m1-1-0")));
        assert_eq!(shown[1]["items"][1]["commandName"], "all-feeds");
        assert_eq!(actions, HashMap::from([("m1-1-0".to_owned(), json!(1))]));
    }
}
