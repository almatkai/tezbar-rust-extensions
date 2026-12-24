//! One menu bar item (notification area on Windows) that refreshes itself in the background.
//!
//! The app does not pass preferences to background work, so they are kept in memory and in
//! protected storage. The lease itself never holds a key.
use crate::secrets;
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
    Own(&'static str),
}

#[derive(Clone, Default, PartialEq)]
pub struct Menu {
    /// Shown next to the icon on macOS. Windows has no such text, so the tooltip repeats it.
    pub title: String,
    pub tooltip: String,
    entries: Vec<(String, Kind)>,
}

impl Menu {
    pub fn named(title: &str, tooltip: &str) -> Self {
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

    #[cfg(test)]
    pub fn titles(&self) -> Vec<&str> {
        self.entries.iter().filter(|(_, kind)| *kind != Kind::Separator).map(|(title, _)| title.as_str()).collect()
    }
}

/// What the menu shows. One process has at most one.
pub trait Source {
    /// Command name, tray resource and lease key.
    const KEY: &'static str;
    const NAME: &'static str;
    const EVERY: Duration;
    fn build(preferences: &Value) -> impl Future<Output = Result<Menu, String>> + Send;
}

struct Inner {
    /// Set while the item is wanted.
    preferences: Option<Value>,
    shown: Option<Menu>,
    actions: Option<HashMap<String, &'static str>>,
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
    let mut items = vec![];
    for (index, (title, kind)) in menu.entries.iter().enumerate() {
        let id = format!("m{drawn}-{index}");
        let mut item = json!({"id": id, "title": title});
        match kind {
            Kind::Label => item["kind"] = json!("section"),
            Kind::Separator => item["kind"] = json!("separator"),
            Kind::Command(name) => item["commandName"] = json!(name),
            Kind::Own(verb) => {
                actions.insert(id, *verb);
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
    ui::checked(ctx.host("host.tray.set", request).await?, "Tezbar could not show the item")?;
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
    let built = match preferences.as_object().is_none_or(|p| p.is_empty()) {
        true => Err(format!("Run the {} command once to connect again", S::NAME)),
        false => S::build(&preferences).await,
    };
    let mut menu = built.unwrap_or_else(|error| {
        let mut menu = Menu::named("!", &format!("{}: {error}", S::NAME));
        menu.label(&error);
        menu
    });
    menu.separator();
    menu.add("Refresh Now", Kind::Own("refresh"));
    menu.add("Open Settings", Kind::Own("settings"));
    menu.add("Remove This Item", Kind::Own("remove"));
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
    let _ = save(ctx, preferences).await;
    Ok(sdk::no_view(&format!("{} is now in the {}", S::NAME, if cfg!(windows) { "notification area" } else { "menu bar" })))
}

async fn save(ctx: &ExtensionContext, preferences: &Value) -> Result<(), String> {
    let preferences = preferences.clone();
    secrets::update(ctx, STORE, move |saved| {
        *saved = preferences;
        Ok(())
    })
    .await
}

async fn remove(ctx: &ExtensionContext, key: &str) -> Result<(), String> {
    let mut inner = TRAY.lock().await;
    let released = ctx.host("host.background.release", json!({"key": key})).await?;
    if released["retained"] == true {
        return Err("Tezbar could not remove the item. Try again.".into());
    }
    inner.preferences = None;
    inner.actions = None;
    inner.shown = None;
    let gone = ctx.host("host.tray.remove", json!({"resourceId": key})).await;
    drop(inner);
    secrets::remove(ctx, STORE).await?;
    gone.map(|_| ())
}

/// The app restarted and hands the lease back.
pub async fn activate<S: Source>(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["key"] != S::KEY {
        return Err("Unknown background key".into());
    }
    retain(ctx, S::KEY).await?;
    let saved = secrets::load(ctx, STORE).await.unwrap_or(json!({}));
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
    let _ = save(ctx, preferences).await;
    WAKE.notify_one();
}

pub async fn event<S: Source>(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    let verb = {
        let inner = TRAY.lock().await;
        (params["resourceId"] == S::KEY)
            .then(|| inner.actions.as_ref()?.get(ui::text(params, "actionId")).copied())
            .flatten()
            .ok_or("That entry is no longer available")?
    };
    match verb {
        "settings" => {
            ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
        }
        "remove" => remove(ctx, S::KEY).await?,
        _ => refresh::<S>(ctx).await?,
    }
    Ok(json!(true))
}
