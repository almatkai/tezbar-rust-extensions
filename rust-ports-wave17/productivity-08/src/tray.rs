//! One menu bar item (notification area on Windows) that refreshes itself in the background.
//!
//! The app does not pass preferences to background work. The ones the menu needs are kept in the
//! extension's own store, which is a readable file; keys go into `secrets` instead.
use crate::{kit::{self, text}, secrets};
use serde_json::{json, Value};
use std::{collections::HashMap, future::Future, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::sync::{Mutex, Notify};

const STORE: &str = "menu-bar";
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

    pub fn action(&mut self, title: &str, data: Value) {
        self.add(title, Kind::Action(data));
    }
}

/// What the menu is built from. `access` holds the keys, `preferences` the rest.
#[derive(Clone, Default, PartialEq)]
pub struct Wish {
    pub access: Value,
    pub preferences: Value,
}

/// What the menu shows. One process has at most one.
pub trait Source {
    /// Command name, tray resource and lease key.
    const KEY: &'static str;
    const NAME: &'static str;
    const EVERY: Duration;
    /// `None` hides the item until there is something to show.
    fn build(ctx: &ExtensionContext, wish: &Wish) -> impl Future<Output = Result<Option<Menu>, String>> + Send;
    /// A click on an own entry. The menu is refreshed afterwards.
    fn clicked(ctx: &ExtensionContext, wish: &Wish, data: &Value) -> impl Future<Output = Result<(), String>> + Send;
    /// "Refresh Now", for a source that otherwise keeps answers for a while.
    fn renew(_ctx: &ExtensionContext, _wish: &Wish) -> impl Future<Output = Result<(), String>> + Send {
        async { Ok(()) }
    }
}

struct Inner {
    /// Set while the item is wanted.
    wish: Option<Wish>,
    shown: Option<Menu>,
    actions: Option<HashMap<String, Value>>,
    drawn: u64,
}

static TRAY: Mutex<Inner> = Mutex::const_new(Inner { wish: None, shown: None, actions: None, drawn: 0 });
static WAKE: Notify = Notify::const_new();

async fn draw(ctx: &ExtensionContext, key: &str, menu: Option<Menu>) -> Result<(), String> {
    let mut inner = TRAY.lock().await;
    if inner.wish.is_none() || inner.shown == menu {
        return Ok(());
    }
    let Some(menu) = menu else {
        ui::checked(ctx.host("host.tray.remove", json!({"resourceId": key})).await?, "Tezbar could not hide the item")?;
        inner.shown = None;
        inner.actions = None;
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

fn footer(menu: &mut Menu) {
    menu.separator();
    menu.action("Refresh Now", json!({"tray": "refresh"}));
    menu.action("Open Settings", json!({"tray": "settings"}));
    menu.action("Remove This Item", json!({"tray": "remove"}));
}

async fn refresh<S: Source>(ctx: &ExtensionContext) -> Result<(), String> {
    // One refresh at a time, so an older answer never replaces a newer one.
    static BUSY: Mutex<()> = Mutex::const_new(());
    let _one = BUSY.lock().await;
    let Some(wish) = TRAY.lock().await.wish.clone() else { return Ok(()) };
    let menu = match S::build(ctx, &wish).await {
        Ok(None) => None,
        Ok(Some(mut menu)) => {
            footer(&mut menu);
            Some(menu)
        }
        Err(error) => {
            let mut menu = Menu::named(&format!("{}: {error}", S::NAME));
            menu.label(&error);
            footer(&mut menu);
            Some(menu)
        }
    };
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

async fn keep(ctx: &ExtensionContext, wish: &Wish) -> Result<(), String> {
    if wish.access.is_object() {
        secrets::save(ctx, VAULT, wish.access.clone()).await?;
    }
    let preferences = wish.preferences.clone();
    kit::change(ctx, STORE, move |store| {
        *store = json!({"preferences": preferences});
        Ok(())
    })
    .await
}

/// The user ran the command: show the item now and keep it.
pub async fn enable<S: Source>(ctx: &ExtensionContext, wish: Wish) -> CoreResult {
    {
        let mut inner = TRAY.lock().await;
        inner.wish = Some(wish.clone());
        inner.shown = None;
    }
    let mut done = refresh::<S>(ctx).await;
    if done.is_ok() {
        done = retain(ctx, S::KEY).await;
    }
    if done.is_ok() {
        done = keep(ctx, &wish).await;
    }
    if let Err(error) = done {
        let _ = remove(ctx, S::KEY).await;
        return Err(error);
    }
    Ok(sdk::no_view(&format!(
        "{} {} in the {}",
        S::NAME,
        if TRAY.lock().await.shown.is_some() { "is now" } else { "will appear" },
        if cfg!(windows) { "notification area" } else { "menu bar" },
    )))
}

async fn remove(ctx: &ExtensionContext, key: &str) -> Result<(), String> {
    let mut inner = TRAY.lock().await;
    let released = ctx.host("host.background.release", json!({"key": key})).await?;
    if released["retained"] == true {
        return Err("Tezbar could not remove the item. Try again.".into());
    }
    inner.wish = None;
    inner.actions = None;
    let gone = ctx.host("host.tray.remove", json!({"resourceId": key})).await;
    inner.shown = None;
    drop(inner);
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
    // Without the keys the menu says what is missing.
    let access = secrets::load(ctx, VAULT).await.unwrap_or(json!({}));
    TRAY.lock().await.wish = Some(Wish { access, preferences: if saved.is_object() { saved.clone() } else { json!({}) } });
    wake();
    Ok(json!(true))
}

pub async fn event<S: Source>(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    let (data, wish) = {
        let inner = TRAY.lock().await;
        let data = (params["resourceId"] == S::KEY)
            .then(|| inner.actions.as_ref()?.get(text(params, "actionId")).cloned())
            .flatten()
            .ok_or("That entry is no longer available")?;
        (data, inner.wish.clone().unwrap_or_default())
    };
    match text(&data, "tray") {
        "refresh" => {
            S::renew(ctx, &wish).await?;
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
                S::clicked(ctx, &wish, &data).await?;
                wake();
            }
        }
    }
    Ok(json!(true))
}

/// Gives a running menu the keys and the preferences the user has set now. Commands with a view
/// call this when they open, so a changed key also reaches the menu.
pub async fn follow(ctx: &ExtensionContext, wish: Wish) -> Result<(), String> {
    {
        let mut inner = TRAY.lock().await;
        if inner.wish.is_none() || inner.wish.as_ref() == Some(&wish) {
            return Ok(());
        }
        inner.wish = Some(wish.clone());
    }
    wake();
    keep(ctx, &wish).await
}
