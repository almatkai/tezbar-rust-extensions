//! Menu bar items (notification area on Windows) that refresh themselves in the background.
//!
//! The app does not pass settings to background work, so the key a menu needs is kept in
//! `secrets`, once for each item and until that item is removed.
use crate::{
    kit::{self, text},
    secrets,
};
use serde_json::{json, Value};
use std::{collections::HashMap, future::Future, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::sync::{Mutex, Notify};

/// The app takes at most 128 entries for an item, with everything in submenus.
pub const ENTRIES: usize = 120;

#[derive(Clone, PartialEq)]
enum Kind {
    Label,
    Separator,
    Action(Value),
    Submenu(Vec<Entry>),
}

#[derive(Clone, PartialEq)]
struct Entry {
    title: String,
    kind: Kind,
}

#[derive(Clone, Default, PartialEq)]
pub struct Menu {
    tooltip: String,
    entries: Vec<Entry>,
}

impl Menu {
    pub fn named(tooltip: &str) -> Self {
        Self { tooltip: tooltip.into(), ..Self::default() }
    }

    fn add(&mut self, title: &str, kind: Kind) {
        let title = ui::clean_line(title, 240);
        self.entries.push(Entry { title: if title.is_empty() { "-".into() } else { title }, kind });
    }

    pub fn label(&mut self, title: &str) {
        self.add(title, Kind::Label);
    }

    pub fn separator(&mut self) {
        self.add("", Kind::Separator);
    }

    pub fn link(&mut self, title: &str, url: &str) {
        self.add(title, Kind::Action(json!({"open": url})));
    }

    pub fn submenu(&mut self, title: &str, menu: Menu) {
        self.add(title, Kind::Submenu(menu.entries));
    }

    /// With everything in submenus.
    pub fn len(&self) -> usize {
        fn count(entries: &[Entry]) -> usize {
            entries.iter().map(|entry| 1 + if let Kind::Submenu(inner) = &entry.kind { count(inner) } else { 0 }).sum()
        }
        count(&self.entries)
    }
}

/// What a menu shows.
pub trait Source {
    /// Command name, tray resource and lease key.
    const KEY: &'static str;
    const NAME: &'static str;
    const EVERY: Duration;
    fn slot() -> &'static Slot;
    fn build(token: &str) -> impl Future<Output = Result<Menu, String>> + Send;
}

/// The running item of one source.
pub struct Slot {
    inner: Mutex<Inner>,
    wake: Notify,
    /// One refresh at a time, so an older answer never replaces a newer one.
    busy: Mutex<()>,
}

struct Inner {
    /// Set while the item is wanted. Empty when the key could not be read.
    token: Option<String>,
    shown: Option<Menu>,
    actions: Option<HashMap<String, Value>>,
    drawn: u64,
}

impl Slot {
    pub const fn new() -> Self {
        Self { inner: Mutex::const_new(Inner { token: None, shown: None, actions: None, drawn: 0 }), wake: Notify::const_new(), busy: Mutex::const_new(()) }
    }
}

fn vault(key: &str) -> String {
    format!("{key}-access")
}

fn entries(list: &[Entry], drawn: u64, actions: &mut HashMap<String, Value>, next: &mut usize) -> Vec<Value> {
    let mut items = vec![];
    for entry in list {
        *next += 1;
        let id = format!("m{drawn}-{next}");
        let mut item = json!({"id": id, "title": entry.title});
        match &entry.kind {
            Kind::Label => item["kind"] = json!("section"),
            Kind::Separator => item["kind"] = json!("separator"),
            Kind::Submenu(inner) => {
                item["kind"] = json!("submenu");
                item["items"] = entries(inner, drawn, actions, next).into();
            }
            Kind::Action(data) => {
                actions.insert(id, data.clone());
            }
        }
        items.push(item);
    }
    items
}

async fn draw<S: Source>(ctx: &ExtensionContext, menu: Menu) -> Result<(), String> {
    let mut inner = S::slot().inner.lock().await;
    if inner.token.is_none() || inner.shown.as_ref() == Some(&menu) {
        return Ok(());
    }
    // New ids for every drawing: a click on an outdated menu must not hit another entry.
    let drawn = inner.drawn + 1;
    let mut actions = HashMap::new();
    let items = entries(&menu.entries, drawn, &mut actions, &mut 0);
    let reply = ctx
        .host("host.tray.set", json!({"resourceId": S::KEY, "title": "", "tooltip": ui::clean_line(&menu.tooltip, 240), "icon": "resources/icon.png", "items": items}))
        .await?;
    ui::checked(reply, "Tezbar could not show the item")?;
    inner.drawn = drawn;
    inner.actions = Some(actions);
    inner.shown = Some(menu);
    Ok(())
}

async fn refresh<S: Source>(ctx: &ExtensionContext) -> Result<(), String> {
    let _one = S::slot().busy.lock().await;
    let Some(token) = S::slot().inner.lock().await.token.clone() else { return Ok(()) };
    let built = if token.is_empty() { Err("The saved token cannot be read. Remove this item, then run the command again.".into()) } else { S::build(&token).await };
    let mut menu = built.unwrap_or_else(|error: String| {
        let mut menu = Menu::named(&format!("{}: {error}", S::NAME));
        menu.label(&error);
        menu
    });
    menu.separator();
    menu.add("Refresh Now", Kind::Action(json!({"tray": "refresh"})));
    menu.add("Open Settings", Kind::Action(json!({"tray": "settings"})));
    menu.add("Remove This Item", Kind::Action(json!({"tray": "remove"})));
    draw::<S>(ctx, menu).await
}

/// Starts the refresh loop. It does nothing until the item is wanted.
pub fn start<S: Source + 'static>(ctx: &ExtensionContext) -> Result<(), String> {
    let background = ctx.clone();
    ctx.spawn(async move {
        loop {
            tokio::select! {
                _ = tokio::time::sleep(S::EVERY) => {}
                _ = S::slot().wake.notified() => {}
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
pub async fn enable<S: Source>(ctx: &ExtensionContext, token: &str) -> CoreResult {
    {
        let mut inner = S::slot().inner.lock().await;
        inner.token = Some(token.to_owned());
        inner.shown = None;
    }
    let mut done = refresh::<S>(ctx).await;
    if done.is_ok() {
        done = retain(ctx, S::KEY).await;
    }
    if done.is_ok() {
        done = secrets::save(ctx, &vault(S::KEY), json!({"token": token})).await;
    }
    if let Err(error) = done {
        let _ = remove::<S>(ctx).await;
        return Err(error);
    }
    Ok(sdk::no_view(&format!("{} is now in the {}", S::NAME, if cfg!(windows) { "notification area" } else { "menu bar" })))
}

async fn remove<S: Source>(ctx: &ExtensionContext) -> Result<(), String> {
    let mut inner = S::slot().inner.lock().await;
    let released = ctx.host("host.background.release", json!({"key": S::KEY})).await?;
    if released["retained"] == true {
        return Err("Tezbar could not remove the item. Try again.".into());
    }
    inner.token = None;
    inner.actions = None;
    let gone = ctx.host("host.tray.remove", json!({"resourceId": S::KEY})).await;
    inner.shown = None;
    drop(inner);
    secrets::remove(ctx, &vault(S::KEY)).await?;
    gone.map(|_| ())
}

/// The app restarted and hands the lease back.
pub async fn activate<S: Source>(ctx: &ExtensionContext) -> CoreResult {
    retain(ctx, S::KEY).await?;
    let saved = secrets::load(ctx, &vault(S::KEY)).await.unwrap_or_default();
    S::slot().inner.lock().await.token = Some(text(&saved, "token").to_owned());
    S::slot().wake.notify_one();
    Ok(json!(true))
}

pub async fn event<S: Source>(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    let data = {
        let inner = S::slot().inner.lock().await;
        inner.actions.as_ref().and_then(|actions| actions.get(text(params, "actionId")).cloned()).ok_or("That entry is no longer available")?
    };
    match text(&data, "tray") {
        "refresh" => refresh::<S>(ctx).await?,
        "settings" => drop(kit::open_settings(ctx).await?),
        "remove" => remove::<S>(ctx).await?,
        _ => drop(ui::open_url(ctx, text(&data, "open")).await?),
    }
    Ok(json!(true))
}

/// Gives a running menu the key the user has set now. Commands with a view call this when they
/// open, so a changed key also reaches the menu.
pub async fn follow<S: Source>(ctx: &ExtensionContext, token: &str) -> Result<(), String> {
    {
        let mut inner = S::slot().inner.lock().await;
        if inner.token.as_deref().is_none_or(|known| known == token) {
            return Ok(());
        }
        inner.token = Some(token.to_owned());
    }
    S::slot().wake.notify_one();
    secrets::save(ctx, &vault(S::KEY), json!({"token": token})).await
}
