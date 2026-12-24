//! One menu bar item (notification area on Windows) that refreshes itself in the background and
//! comes back after a restart of the app.
use crate::kit::text;
use serde_json::{json, Value};
use std::{collections::HashMap, future::Future, time::Duration};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::sync::{Mutex, Notify};

#[derive(Clone, Default, PartialEq)]
pub struct Menu {
    /// Shown next to the icon on macOS. Windows has no such text, so it starts the tooltip too.
    pub title: String,
    pub tooltip: String,
    pub items: Vec<(Value, Option<Value>)>,
}

impl Menu {
    fn add(&mut self, title: &str, mut props: Value, action: Option<Value>) {
        let title = ui::clean_line(title, 240);
        props["title"] = json!(if title.is_empty() { "-" } else { &title });
        self.items.push((props, action));
    }

    pub fn label(&mut self, title: &str) {
        self.add(title, json!({"kind": "section"}), None);
    }

    pub fn separator(&mut self) {
        self.add("", json!({"kind": "separator"}), None);
    }

    /// Opens a view command of this extension.
    pub fn command(&mut self, title: &str, name: &str) {
        self.add(title, json!({"commandName": name}), None);
    }

    pub fn action(&mut self, title: &str, data: Value) {
        self.add(title, json!({}), Some(data));
    }
}

/// What the menu shows. One process has at most one.
pub trait Source {
    /// Command name, tray resource and lease key.
    const KEY: &'static str;
    const EVERY: Duration;
    /// The labels of the entries "refresh" and "remove".
    const REFRESH: &'static str;
    const REMOVE: &'static str;
    /// `fresh` asks for new data; otherwise data that is still current will do. A problem is
    /// something to show in the menu, not a reason to have none.
    fn build(ctx: &ExtensionContext, fresh: bool) -> impl Future<Output = Menu> + Send;
    fn clicked(ctx: &ExtensionContext, data: &Value) -> impl Future<Output = Result<(), String>> + Send;
}

struct Inner {
    wanted: bool,
    shown: Option<Menu>,
    actions: Option<HashMap<String, Value>>,
    drawn: u64,
}

static TRAY: Mutex<Inner> = Mutex::const_new(Inner { wanted: false, shown: None, actions: None, drawn: 0 });
static WAKE: Notify = Notify::const_new();

async fn draw(ctx: &ExtensionContext, key: &str, menu: Menu) -> Result<(), String> {
    let mut inner = TRAY.lock().await;
    if !inner.wanted || inner.shown.as_ref() == Some(&menu) {
        return Ok(());
    }
    // New ids for every drawing: a click on an outdated menu must not hit another entry.
    let drawn = inner.drawn + 1;
    let mut actions = HashMap::new();
    let mut items = vec![];
    for (index, (props, action)) in menu.items.iter().enumerate() {
        let id = format!("m{drawn}-{index}");
        let mut item = props.clone();
        item["id"] = json!(id);
        items.push(item);
        if let Some(data) = action {
            actions.insert(id, data.clone());
        }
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
    inner.actions = Some(actions);
    inner.shown = Some(menu);
    Ok(())
}

async fn refresh<S: Source>(ctx: &ExtensionContext, fresh: bool) -> Result<(), String> {
    // One refresh at a time, so an older answer never replaces a newer one.
    static BUSY: Mutex<()> = Mutex::const_new(());
    let _one = BUSY.lock().await;
    if !TRAY.lock().await.wanted {
        return Ok(());
    }
    let mut menu = S::build(ctx, fresh).await;
    menu.separator();
    menu.action(S::REFRESH, json!({"tray": "refresh"}));
    menu.action(S::REMOVE, json!({"tray": "remove"}));
    draw(ctx, S::KEY, menu).await
}

/// Starts the refresh loop. It does nothing until the item is wanted.
pub fn start<S: Source + 'static>(ctx: &ExtensionContext) -> Result<(), String> {
    let background = ctx.clone();
    ctx.spawn(async move {
        loop {
            let fresh = tokio::select! {
                _ = tokio::time::sleep(S::EVERY) => true,
                _ = WAKE.notified() => false,
            };
            // A failure to draw is retried on the next round.
            let _ = refresh::<S>(&background, fresh).await;
        }
    })
}

async fn retain(ctx: &ExtensionContext, key: &str) -> Result<(), String> {
    let reply = ctx.host("host.background.retain", json!({"key": key, "durable": true, "data": {}})).await?;
    if reply["retained"] == true { Ok(()) } else { Err("Tezbar could not keep the menu running. Try again.".into()) }
}

/// Redraws the menu soon, after a change made in another command. `false` when there is no menu.
pub async fn changed() -> bool {
    let wanted = TRAY.lock().await.wanted;
    if wanted {
        WAKE.notify_one();
    }
    wanted
}

/// The user ran the command: show the item now and keep it.
pub async fn enable<S: Source>(ctx: &ExtensionContext) -> Result<(), String> {
    {
        let mut inner = TRAY.lock().await;
        inner.wanted = true;
        inner.shown = None;
    }
    let result = match refresh::<S>(ctx, false).await {
        Ok(()) => retain(ctx, S::KEY).await,
        failed => failed,
    };
    if result.is_err() {
        // Without the lease the numbers would freeze: show nothing instead.
        let mut inner = TRAY.lock().await;
        inner.wanted = false;
        inner.shown = None;
        let _ = ctx.host("host.tray.remove", json!({"resourceId": S::KEY})).await;
    }
    result
}

/// Gives the lease back first. If that fails the item stays, so it can be tried again.
async fn remove(ctx: &ExtensionContext, key: &str) -> Result<(), String> {
    let mut inner = TRAY.lock().await;
    let reply = ctx.host("host.background.release", json!({"key": key})).await?;
    if reply["retained"] == true {
        return Err("Tezbar could not remove the menu. Try again.".into());
    }
    inner.wanted = false;
    inner.shown = None;
    inner.actions = None;
    ui::checked(ctx.host("host.tray.remove", json!({"resourceId": key})).await?, "Tezbar could not remove the menu. Try again.")?;
    Ok(())
}

/// The app restarted and hands the lease back.
pub async fn activate<S: Source>(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["key"] != S::KEY {
        return Err("Unknown background key".into());
    }
    retain(ctx, S::KEY).await?;
    TRAY.lock().await.wanted = true;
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
        "refresh" => refresh::<S>(ctx, true).await?,
        "remove" => remove(ctx, S::KEY).await?,
        _ => {
            S::clicked(ctx, &data).await?;
            refresh::<S>(ctx, false).await?;
        }
    }
    Ok(json!(true))
}
