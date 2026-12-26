//! One menu bar item (notification area on Windows) that refreshes itself in the background.
//! After the accepted lane `developer-tools-09`.
use crate::kit::text;
use serde_json::{json, Value};
use std::{collections::HashMap, future::Future, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::sync::{Mutex, Notify};

/// The app takes 128 entries.
const MOST: usize = 120;

#[derive(Debug, Clone, PartialEq)]
enum Kind {
    Label,
    Separator,
    Command(&'static str),
    Action(Value),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Menu {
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

    /// Opens a view command of this extension.
    pub fn command(&mut self, title: &str, name: &'static str) {
        self.add(title, Kind::Command(name));
    }

    pub fn action(&mut self, title: &str, data: Value) {
        self.add(title, Kind::Action(data));
    }

    #[cfg(test)]
    pub fn lines(&self) -> Vec<&str> {
        self.entries.iter().map(|(title, _)| title.as_str()).collect()
    }
}

/// What the menu shows. One process has at most one.
pub trait Source {
    /// Command name, tray resource and lease key.
    const KEY: &'static str;
    const NAME: &'static str;
    const EVERY: Duration;
    fn build(ctx: &ExtensionContext) -> impl Future<Output = Result<Menu, String>> + Send;
    /// A click on an own entry.
    fn clicked(ctx: &ExtensionContext, data: &Value) -> impl Future<Output = Result<(), String>> + Send;
    /// The user removed the item: delete what was kept for it.
    fn forget(ctx: &ExtensionContext) -> impl Future<Output = Result<(), String>> + Send;
}

struct Inner {
    wanted: bool,
    shown: Option<Menu>,
    actions: Option<HashMap<String, Value>>,
    drawn: u64,
}

static TRAY: Mutex<Inner> = Mutex::const_new(Inner { wanted: false, shown: None, actions: None, drawn: 0 });
static WAKE: Notify = Notify::const_new();

/// The entries as the app wants them. `actions` learns what each id does.
fn rows(entries: &[(String, Kind)], drawn: u64, actions: &mut HashMap<String, Value>) -> Vec<Value> {
    let row = |(index, (title, kind)): (usize, &(String, Kind))| {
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
    };
    entries.iter().enumerate().map(row).collect()
}

async fn draw(ctx: &ExtensionContext, key: &str, menu: Menu) -> Result<(), String> {
    let mut inner = TRAY.lock().await;
    if !inner.wanted || inner.shown.as_ref() == Some(&menu) {
        return Ok(());
    }
    // New ids for every drawing: a click on an outdated menu must not hit another entry.
    let drawn = inner.drawn + 1;
    let mut actions = HashMap::new();
    let items = rows(&menu.entries, drawn, &mut actions);
    let request = json!({
        "resourceId": key,
        "title": ui::clean_line(&menu.title, 180),
        "tooltip": ui::clean_line(&menu.tooltip, 240),
        "icon": "resources/icon.png",
        "items": items,
    });
    let reply = ctx.host("host.tray.set", request).await?;
    ui::checked(reply, "Tezbar could not show the item")?;
    inner.drawn = drawn;
    inner.actions = Some(actions);
    inner.shown = Some(menu);
    Ok(())
}

/// Entries that did not fit are dropped from the end, so that the last ones here always do.
fn finish(menu: &mut Menu) {
    menu.entries.truncate(MOST);
    menu.separator();
    menu.action("Refresh Now", json!({"tray": "refresh"}));
    menu.action("Extension Settings", json!({"tray": "settings"}));
    menu.action("Remove This Item", json!({"tray": "remove"}));
}

async fn refresh<S: Source>(ctx: &ExtensionContext) -> Result<(), String> {
    // One refresh at a time, so an older answer never replaces a newer one.
    static BUSY: Mutex<()> = Mutex::const_new(());
    let _one = BUSY.lock().await;
    if !TRAY.lock().await.wanted {
        return Ok(());
    }
    let mut menu = S::build(ctx).await.unwrap_or_else(|error| {
        let mut menu = Menu { tooltip: format!("{}: {error}", S::NAME), ..Menu::default() };
        menu.label(&error);
        menu
    });
    finish(&mut menu);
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
pub async fn enable<S: Source>(ctx: &ExtensionContext) -> CoreResult {
    {
        let mut inner = TRAY.lock().await;
        inner.wanted = true;
        inner.shown = None;
    }
    let shown = match refresh::<S>(ctx).await {
        Ok(()) => retain(ctx, S::KEY).await,
        failed => failed,
    };
    if let Err(error) = shown {
        let _ = remove::<S>(ctx).await;
        return Err(error);
    }
    Ok(sdk::no_view(&format!("{} is now in the {}", S::NAME, if cfg!(windows) { "notification area" } else { "menu bar" })))
}

async fn remove<S: Source>(ctx: &ExtensionContext) -> Result<(), String> {
    let mut inner = TRAY.lock().await;
    let released = ctx.host("host.background.release", json!({"key": S::KEY})).await?;
    if released["retained"] == true {
        return Err("Tezbar could not remove the item. Try again.".into());
    }
    inner.wanted = false;
    inner.actions = None;
    let gone = ctx.host("host.tray.remove", json!({"resourceId": S::KEY})).await;
    inner.shown = None;
    drop(inner);
    S::forget(ctx).await?;
    gone.map(|_| ())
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
        let wanted = inner.actions.as_ref().filter(|_| params["resourceId"] == S::KEY);
        wanted.and_then(|actions| actions.get(text(params, "actionId")).cloned()).ok_or("That entry is no longer available")?
    };
    match text(&data, "tray") {
        "refresh" => refresh::<S>(ctx).await?,
        "settings" => {
            crate::kit::open_settings(ctx).await?;
        }
        "remove" => remove::<S>(ctx).await?,
        _ => S::clicked(ctx, &data).await?,
    }
    Ok(json!(true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_menu_keeps_its_last_entries() {
        let mut menu = Menu::default();
        for entry in 0..200 {
            menu.action(&format!("Действие {entry}"), json!(entry));
        }
        finish(&mut menu);
        let mut actions = HashMap::new();
        let items = rows(&menu.entries, 1, &mut actions);
        assert_eq!((items.len(), &actions["m1-7"], &items[123]["title"]), (MOST + 4, &json!(7), &json!("Remove This Item")));
    }
}
