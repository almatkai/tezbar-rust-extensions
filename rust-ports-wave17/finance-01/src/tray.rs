//! One menu bar item (notification area on Windows) that refreshes itself in the background.
//!
//! The app does not pass preferences to background work, so the ones the menu needs are kept in the
//! extension's own store. That file is readable: tokens never go there but into `secrets`, under
//! the name `VAULT`.
use crate::{kit::{self, text}, secrets};
use serde_json::{json, Value};
use std::{collections::HashMap, future::Future, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::sync::{Mutex, Notify};

const STORE: &str = "menu-bar";
pub const VAULT: &str = "menu-bar-access";

#[derive(Clone, PartialEq)]
enum Kind {
    Label,
    Separator,
    Action(Value, Option<bool>),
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
        // The app takes at most 128 entries; the last ones belong to the footer.
        if self.entries.len() < 110 {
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
        self.add(title, Kind::Action(data, None));
    }

    pub fn choice(&mut self, title: &str, checked: bool, data: Value) {
        self.add(title, Kind::Action(data, Some(checked)));
    }

    /// Opens a web page.
    pub fn link(&mut self, title: &str, url: &str) {
        self.action(title, json!({"open": url}));
    }

    fn footer(&mut self) {
        self.entries.push(("-".into(), Kind::Separator));
        for (title, name) in [("Refresh Now", "refresh"), ("Open Settings", "settings"), ("Remove This Item", "remove")] {
            self.entries.push((title.into(), Kind::Action(json!({"tray": name}), None)));
        }
    }
}

/// What the menu shows. One process has at most one.
pub trait Source {
    /// Command name, tray resource and lease key.
    const KEY: &'static str;
    const NAME: &'static str;
    fn every(preferences: &Value) -> Duration;
    fn build(ctx: &ExtensionContext, preferences: &Value) -> impl Future<Output = Result<Menu, String>> + Send;
    /// A click on an own entry. The menu is refreshed afterwards.
    fn clicked(ctx: &ExtensionContext, data: &Value) -> impl Future<Output = Result<(), String>> + Send;
    /// The user asked for fresh data, so `build` must not use what it kept.
    fn forget() {}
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

/// Shows `menu`, unless the item was removed or already looks like this.
async fn draw(ctx: &ExtensionContext, key: &str, menu: Menu) -> Result<(), String> {
    let mut guard = TRAY.lock().await;
    let Some(inner) = guard.as_mut().filter(|inner| inner.preferences.is_some() && inner.shown.as_ref() != Some(&menu)) else {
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
    ui::checked(reply, "Tezbar could not show the item")?;
    inner.drawn = drawn;
    inner.actions = actions;
    inner.shown = Some(menu);
    Ok(())
}

async fn wanted() -> Option<Value> {
    TRAY.lock().await.as_ref()?.preferences.clone()
}

async fn refresh<S: Source>(ctx: &ExtensionContext) -> Result<(), String> {
    // One refresh at a time, so an older answer never replaces a newer one.
    static BUSY: Mutex<()> = Mutex::const_new(());
    let _one = BUSY.lock().await;
    let Some(preferences) = wanted().await else { return Ok(()) };
    let mut menu = S::build(ctx, &preferences).await.unwrap_or_else(|error| {
        let mut menu = Menu::named(&format!("{}: {error}", S::NAME));
        menu.label(&error);
        menu
    });
    menu.footer();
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
            let every = S::every(&wanted().await.unwrap_or_default());
            tokio::select! {
                _ = tokio::time::sleep(every) => {}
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

async fn want(preferences: Value) {
    let mut guard = TRAY.lock().await;
    let drawn = guard.as_ref().map_or(0, |inner| inner.drawn);
    *guard = Some(Inner { preferences: Some(preferences), shown: None, actions: HashMap::new(), drawn });
}

/// The user ran the command: show the item now and keep it.
pub async fn enable<S: Source>(ctx: &ExtensionContext, preferences: Value) -> CoreResult {
    want(preferences.clone()).await;
    let shown = match refresh::<S>(ctx).await {
        Ok(()) => retain(ctx, S::KEY).await,
        failed => failed,
    };
    let kept = match shown {
        Ok(()) => kit::change(ctx, STORE, move |store| {
            *store = json!({"preferences": preferences});
            Ok(())
        })
        .await,
        failed => failed,
    };
    if let Err(error) = kept {
        let _ = remove(ctx, S::KEY).await;
        return Err(error);
    }
    // The waiting time may have changed with the preferences.
    wake();
    Ok(sdk::no_view(&format!("{} is now in the {}", S::NAME, if cfg!(windows) { "notification area" } else { "menu bar" })))
}

async fn remove(ctx: &ExtensionContext, key: &str) -> Result<(), String> {
    let released = ctx.host("host.background.release", json!({"key": key})).await?;
    if released["retained"] == true {
        return Err("Tezbar could not remove the item. Try again.".into());
    }
    {
        let mut guard = TRAY.lock().await;
        if let Some(inner) = guard.as_mut() {
            inner.preferences = None;
            inner.shown = None;
            inner.actions.clear();
        }
    }
    let gone = ctx.host("host.tray.remove", json!({"resourceId": key})).await;
    secrets::remove(ctx, VAULT).await?;
    kit::change(ctx, STORE, |store| {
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
    want(if saved.is_object() { saved.clone() } else { json!({}) }).await;
    wake();
    Ok(json!(true))
}

pub async fn event<S: Source>(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    let data = {
        let guard = TRAY.lock().await;
        guard
            .as_ref()
            .filter(|_| params["resourceId"] == S::KEY)
            .and_then(|inner| inner.actions.get(text(params, "actionId")).cloned())
            .ok_or("That entry is no longer available")?
    };
    match text(&data, "tray") {
        "refresh" => {
            S::forget();
            refresh::<S>(ctx).await?;
        }
        "settings" => {
            kit::open_settings(ctx).await?;
        }
        "remove" => remove(ctx, S::KEY).await?,
        _ => {
            if let Some(url) = data["open"].as_str() {
                ui::open_url(ctx, url).await?;
            } else {
                S::clicked(ctx, &data).await?;
                wake();
            }
        }
    }
    Ok(json!(true))
}

/// Gives a running menu the token and the preferences the user has set now. Commands with a view
/// call this when they open, so a changed key also reaches the menu.
pub async fn follow(ctx: &ExtensionContext, access: Value, preferences: Value) -> Result<(), String> {
    let store = sdk::read_store(ctx, STORE).await?;
    if !store["preferences"].is_object() {
        return Ok(());
    }
    let same = secrets::load(ctx, VAULT).await.is_ok_and(|saved| saved == access) && store["preferences"] == preferences;
    if same {
        return Ok(());
    }
    keep(ctx, access).await?;
    let wish = preferences.clone();
    kit::change(ctx, STORE, move |store| {
        *store = json!({"preferences": wish});
        Ok(())
    })
    .await?;
    if let Some(inner) = TRAY.lock().await.as_mut().filter(|inner| inner.preferences.is_some()) {
        inner.preferences = Some(preferences);
    }
    wake();
    Ok(())
}

/// Saves what the menu needs to sign in.
pub async fn keep(ctx: &ExtensionContext, access: Value) -> Result<(), String> {
    // A damaged file must not block a new token.
    if secrets::load(ctx, VAULT).await.is_err() {
        secrets::remove(ctx, VAULT).await?;
    }
    secrets::update(ctx, VAULT, move |saved| {
        *saved = access;
        Ok(())
    })
    .await
}
