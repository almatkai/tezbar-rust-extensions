//! One menu bar item (notification area on Windows) that refreshes itself in the background.
//! From the accepted lane `productivity-14`.
//!
//! The app does not pass preferences to background work, so the key the menu needs is kept in
//! `secrets`.
use crate::{kit::{self, text}, secrets};
use serde_json::{json, Value};
use std::{collections::HashMap, future::Future, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::sync::{Mutex, Notify};

const VAULT: &str = "menu-bar-access";

#[derive(Clone, PartialEq)]
enum Kind {
    Label,
    Separator,
    Command(&'static str),
    Action(Value),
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

    pub fn open(&mut self, title: &str, url: &str) {
        self.add(title, Kind::Action(json!({"open": url})));
    }

    fn action(&mut self, title: &str, data: Value) {
        self.add(title, Kind::Action(data));
    }
}

/// What the menu shows. One process has at most one.
pub trait Source {
    /// Command name, tray resource and lease key.
    const KEY: &'static str;
    const NAME: &'static str;
    const EVERY: Duration;
    /// `access` holds the keys.
    fn build(access: &Value) -> impl Future<Output = Result<Menu, String>> + Send;
}

struct Inner {
    /// The keys; set while the item is wanted.
    access: Option<Value>,
    shown: Option<Menu>,
    actions: Option<HashMap<String, Value>>,
    drawn: u64,
}

static TRAY: Mutex<Inner> = Mutex::const_new(Inner { access: None, shown: None, actions: None, drawn: 0 });
static WAKE: Notify = Notify::const_new();

async fn draw(ctx: &ExtensionContext, key: &str, menu: Menu) -> Result<(), String> {
    let mut inner = TRAY.lock().await;
    if inner.access.is_none() || inner.shown.as_ref() == Some(&menu) {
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
                Kind::Action(data) => {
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
    inner.actions = Some(actions);
    inner.shown = Some(menu);
    Ok(())
}

async fn refresh<S: Source>(ctx: &ExtensionContext) -> Result<(), String> {
    // One refresh at a time, so an older answer never replaces a newer one.
    static BUSY: Mutex<()> = Mutex::const_new(());
    let _one = BUSY.lock().await;
    let Some(access) = TRAY.lock().await.access.clone() else { return Ok(()) };
    let mut menu = S::build(&access).await.unwrap_or_else(|error| {
        let mut menu = Menu::named(&format!("{}: {error}", S::NAME));
        menu.label(&error);
        menu
    });
    menu.separator();
    menu.action("Refresh Now", json!({"tray": "refresh"}));
    menu.action("Open Settings", json!({"tray": "settings"}));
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

async fn retain(ctx: &ExtensionContext, key: &str) -> Result<(), String> {
    let reply = ctx.host("host.background.retain", json!({"key": key, "durable": true, "data": {}})).await?;
    if reply["retained"] == true { Ok(()) } else { Err("Tezbar could not keep the item running. Try again.".into()) }
}

/// The user ran the command: show the item now and keep it.
pub async fn enable<S: Source>(ctx: &ExtensionContext, access: Value) -> CoreResult {
    {
        let mut inner = TRAY.lock().await;
        inner.access = Some(access.clone());
        inner.shown = None;
    }
    let mut done = refresh::<S>(ctx).await;
    if done.is_ok() {
        done = retain(ctx, S::KEY).await;
    }
    if done.is_ok() {
        done = secrets::save(ctx, VAULT, access).await;
    }
    if let Err(error) = done {
        let _ = remove(ctx, S::KEY).await;
        return Err(error);
    }
    Ok(sdk::no_view(&format!("{} is now in the {}", S::NAME, if cfg!(windows) { "notification area" } else { "menu bar" })))
}

async fn remove(ctx: &ExtensionContext, key: &str) -> Result<(), String> {
    let mut inner = TRAY.lock().await;
    let released = ctx.host("host.background.release", json!({"key": key})).await?;
    if released["retained"] == true {
        return Err("Tezbar could not remove the item. Try again.".into());
    }
    inner.access = None;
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
    // Without the keys the menu says what is missing.
    let access = secrets::load(ctx, VAULT).await.unwrap_or(json!({}));
    TRAY.lock().await.access = Some(access);
    WAKE.notify_one();
    Ok(json!(true))
}

pub async fn event<S: Source>(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    let data = {
        let inner = TRAY.lock().await;
        (params["resourceId"] == S::KEY)
            .then(|| inner.actions.as_ref()?.get(text(params, "actionId")).cloned())
            .flatten()
            .ok_or("That entry is no longer available")?
    };
    match text(&data, "tray") {
        "refresh" => refresh::<S>(ctx).await?,
        "settings" => {
            kit::open_settings(ctx).await?;
        }
        "remove" => remove(ctx, S::KEY).await?,
        _ => {
            ui::open_url(ctx, text(&data, "open")).await?;
        }
    }
    Ok(json!(true))
}

/// Gives a running menu the keys the user has set now. Commands with a view call this when they
/// open, so a changed key also reaches the menu.
pub async fn follow(ctx: &ExtensionContext, access: Value) -> Result<(), String> {
    {
        let mut inner = TRAY.lock().await;
        if inner.access.is_none() || inner.access.as_ref() == Some(&access) {
            return Ok(());
        }
        inner.access = Some(access.clone());
    }
    WAKE.notify_one();
    secrets::save(ctx, VAULT, access).await
}
