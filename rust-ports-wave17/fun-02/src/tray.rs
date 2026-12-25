//! One menu bar item (notification area on Windows) that refreshes itself in the background.
//! Follows `fun-b/src/tray.rs` of wave 16. The extension that uses it has no preferences.
use serde_json::{json, Value};
use std::{collections::HashMap, future::Future, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, text};
use tokio::sync::{Mutex, Notify};

#[derive(Clone, PartialEq)]
enum Kind {
    Label,
    Separator,
    Action(Value),
}

#[derive(Clone, Default, PartialEq)]
pub struct Menu {
    /// Shown next to the icon on macOS. Windows shows only the tooltip.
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

    pub fn action(&mut self, title: &str, data: Value) {
        self.add(title, Kind::Action(data));
    }
}

/// What the menu shows. One process has at most one.
pub trait Source {
    /// Command name, tray resource and lease key.
    const KEY: &'static str;
    const NAME: &'static str;
    const EVERY: Duration;
    /// A problem is something to show in the menu, not a reason to have none.
    fn build(ctx: &ExtensionContext) -> impl Future<Output = Menu> + Send;
    fn clicked(ctx: &ExtensionContext, data: &Value) -> impl Future<Output = Result<(), String>> + Send;
}

#[derive(Default)]
struct Inner {
    wanted: bool,
    shown: Option<Menu>,
    actions: HashMap<String, Value>,
    drawn: u64,
}

static TRAY: Mutex<Option<Inner>> = Mutex::const_new(None);
static WAKE: Notify = Notify::const_new();

async fn draw(ctx: &ExtensionContext, key: &str, menu: Menu) -> Result<(), String> {
    let mut guard = TRAY.lock().await;
    let Some(inner) = guard.as_mut().filter(|inner| inner.wanted && inner.shown.as_ref() != Some(&menu)) else {
        return Ok(());
    };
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
            Kind::Action(data) => {
                actions.insert(id, data.clone());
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
    ui::checked(ctx.host("host.tray.set", request).await?, "Tezbar could not show the menu")?;
    inner.drawn = drawn;
    inner.actions = actions;
    inner.shown = Some(menu);
    Ok(())
}

async fn refresh<S: Source>(ctx: &ExtensionContext) -> Result<(), String> {
    // One refresh at a time, so an older answer never replaces a newer one.
    static BUSY: Mutex<()> = Mutex::const_new(());
    let _one = BUSY.lock().await;
    if !TRAY.lock().await.as_ref().is_some_and(|inner| inner.wanted) {
        return Ok(());
    }
    let mut menu = S::build(ctx).await;
    menu.separator();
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
    if reply["retained"] == true { Ok(()) } else { Err("Tezbar could not keep the menu running. Try again.".into()) }
}

async fn want() {
    let mut guard = TRAY.lock().await;
    let inner = guard.get_or_insert_with(Inner::default);
    inner.wanted = true;
    inner.shown = None;
}

/// The user ran the command: show the item now and keep it.
pub async fn enable<S: Source>(ctx: &ExtensionContext) -> CoreResult {
    want().await;
    let shown = match refresh::<S>(ctx).await {
        Ok(()) => retain(ctx, S::KEY).await,
        failed => failed,
    };
    if let Err(error) = shown {
        // Without the lease the menu would freeze: show nothing instead.
        let _ = remove(ctx, S::KEY).await;
        return Err(error);
    }
    let place = if cfg!(windows) { "notification area" } else { "menu bar" };
    Ok(sdk::no_view(&format!("{} is now in the {place}", S::NAME)))
}

/// Gives the lease back first. If that fails the item stays, so it can be tried again.
async fn remove(ctx: &ExtensionContext, key: &str) -> Result<(), String> {
    let mut guard = TRAY.lock().await;
    let released = ctx.host("host.background.release", json!({"key": key})).await?;
    if released["retained"] == true {
        return Err("Tezbar could not remove the menu. Try again.".into());
    }
    *guard = None;
    let gone = ctx.host("host.tray.remove", json!({"resourceId": key})).await?;
    ui::checked(gone, "Tezbar could not remove the menu. Try again.").map(|_| ())
}

/// The app restarted and hands the lease back.
pub async fn activate<S: Source>(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["key"] != S::KEY {
        return Err("Unknown background key".into());
    }
    retain(ctx, S::KEY).await?;
    want().await;
    WAKE.notify_one();
    Ok(json!(true))
}

pub async fn event<S: Source>(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    let data = {
        let guard = TRAY.lock().await;
        let inner = guard.as_ref().filter(|_| params["resourceId"] == S::KEY);
        inner.and_then(|inner| inner.actions.get(text(params, "actionId")).cloned()).ok_or("That entry is no longer available")?
    };
    if text(&data, "tray") == "remove" {
        remove(ctx, S::KEY).await?;
    } else {
        S::clicked(ctx, &data).await?;
        refresh::<S>(ctx).await?;
    }
    Ok(json!(true))
}

/// A view of the same extension has changed what the menu shows.
pub fn changed() {
    WAKE.notify_one();
}
