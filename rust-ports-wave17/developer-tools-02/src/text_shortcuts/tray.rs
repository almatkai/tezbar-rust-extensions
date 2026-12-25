//! The shortcuts as a menu in the menu bar (notification area on Windows).
use super::{library::{self, Library, Shortcut, TAGS}, work_on_text};
use crate::shared;
use serde_json::{json, Value};
use std::collections::HashMap;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::sync::Mutex;

const KEY: &str = "shortcut-library-menu-bar";
const STORE: &str = "menu-bar";
/// The app takes 128 entries, submenus included. The built-in ones and the rest of the menu need
/// about 70.
const OWN: usize = 50;

struct Tray {
    /// Set while the menu is wanted.
    preferences: Option<Value>,
    actions: HashMap<String, String>,
    drawn: u64,
}

static TRAY: Mutex<Option<Tray>> = Mutex::const_new(None);

fn entry(actions: &mut HashMap<String, String>, drawn: u64, title: &str, does: &str) -> Value {
    // New ids for every drawing: a click on an outdated menu must not run something else.
    let id = format!("m{drawn}-{}", actions.len());
    actions.insert(id.clone(), does.to_owned());
    let title = ui::clean_line(title, 200);
    json!({"id": id, "title": if title.is_empty() { "-" } else { &title }})
}

fn menu(own: &[Shortcut], ready: &[Shortcut], preferences: &Value, drawn: u64) -> (Vec<Value>, HashMap<String, String>) {
    let mut actions = HashMap::new();
    let mut items = vec![];
    let own: Vec<&Shortcut> = own.iter().take(OWN).collect();
    for tag in TAGS {
        // The setting of a group hides the person's own shortcuts of that group here too.
        if preferences[library::preference(tag)] == false {
            continue;
        }
        let first = |shortcut: &&Shortcut| shortcut.tags.first().map_or(*tag == "Other", |first| first == tag);
        let rows: Vec<Value> = own
            .iter()
            .copied()
            .filter(first)
            .chain(ready.iter().filter(|s| s.tags.last().is_some_and(|last| last == tag)))
            .map(|shortcut| entry(&mut actions, drawn, &shortcut.name, &shortcut.id))
            .collect();
        if !rows.is_empty() {
            items.push(json!({"id": format!("group-{tag}"), "title": tag, "kind": "submenu", "items": rows}));
        }
    }
    items.push(json!({"id": "line", "title": "-", "kind": "separator"}));
    items.push(json!({"id": "library", "title": "Shortcut Library", "commandName": "shortcut-library"}));
    items.push(json!({"id": "create", "title": "Create Shortcut", "commandName": "create-shortcut"}));
    items.push(entry(&mut actions, drawn, "Open Settings", "settings"));
    items.push(entry(&mut actions, drawn, "Remove This Menu", "remove"));
    (items, actions)
}

async fn draw(ctx: &ExtensionContext, tray: &mut Tray) -> Result<(), String> {
    let Some(preferences) = tray.preferences.clone() else { return Ok(()) };
    let (own, ready) = Library::open(ctx).await?.sorted(&preferences);
    tray.drawn += 1;
    let (items, actions) = menu(&own, &ready, &preferences, tray.drawn);
    let shown = json!({"resourceId": KEY, "title": "", "tooltip": "Text Shortcuts", "icon": "resources/icon.png", "items": items});
    ui::checked(ctx.host("host.tray.set", shown).await?, "Tezbar could not show the menu")?;
    tray.actions = actions;
    Ok(())
}

async fn retain(ctx: &ExtensionContext) -> Result<(), String> {
    let reply = ctx.host("host.background.retain", json!({"key": KEY, "durable": true, "data": {}})).await?;
    if reply["retained"] == true { Ok(()) } else { Err("Tezbar could not keep the menu. Try again.".into()) }
}

/// Shows the shortcuts as they are now, if the menu is on.
pub async fn refresh(ctx: &ExtensionContext) {
    if let Some(tray) = TRAY.lock().await.as_mut() {
        // The menu keeps its old entries if this fails; they still work.
        let _ = draw(ctx, tray).await;
    }
}

/// The person ran the command: show the menu and keep it.
pub async fn enable(ctx: &ExtensionContext, preferences: &Value) -> CoreResult {
    let mut slot = TRAY.lock().await;
    let drawn = slot.as_ref().map_or(0, |tray| tray.drawn);
    let mut tray = Tray { preferences: Some(preferences.clone()), actions: HashMap::new(), drawn };
    draw(ctx, &mut tray).await?;
    if let Err(reason) = retain(ctx).await {
        let _ = ctx.host("host.tray.remove", json!({"resourceId": KEY})).await;
        *slot = None;
        return Err(reason);
    }
    *slot = Some(tray);
    drop(slot);
    let kept = preferences.clone();
    // Without this file the menu comes back with all groups after a restart.
    let _ = sdk::update_store(ctx, STORE, move |store| {
        *store = json!({"preferences": kept});
        Ok(())
    })
    .await;
    Ok(sdk::no_view(&format!("Text Shortcuts is now in the {}", if cfg!(windows) { "notification area" } else { "menu bar" })))
}

async fn remove(ctx: &ExtensionContext) -> Result<(), String> {
    let mut slot = TRAY.lock().await;
    let released = ctx.host("host.background.release", json!({"key": KEY})).await?;
    if released["retained"] == true {
        return Err("Tezbar could not remove the menu. Try again.".into());
    }
    *slot = None;
    ctx.host("host.tray.remove", json!({"resourceId": KEY})).await.map(|_| ())
}

/// The app restarted and hands the menu back.
pub async fn activate(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["key"] != KEY {
        return Err("Unknown background key".into());
    }
    retain(ctx).await?;
    let store = sdk::read_store(ctx, STORE).await.unwrap_or(json!({}));
    let mut tray = Tray { preferences: Some(store["preferences"].clone()), actions: HashMap::new(), drawn: 0 };
    draw(ctx, &mut tray).await?;
    *TRAY.lock().await = Some(tray);
    Ok(json!(true))
}

/// A click on an entry.
pub async fn event(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    let (does, preferences) = {
        let slot = TRAY.lock().await;
        let found = slot.as_ref().filter(|_| params["resourceId"] == KEY);
        let found = found.and_then(|tray| Some((tray.actions.get(ui::text(params, "actionId"))?.clone(), tray.preferences.clone()?)));
        found.ok_or("That entry is no longer available")?
    };
    match does.as_str() {
        "settings" => {
            shared::open_settings(ctx).await?;
        }
        "remove" => remove(ctx).await?,
        id => {
            let shortcut = Library::open(ctx).await?.find(id).ok_or("That shortcut no longer exists")?;
            let copies = preferences["primaryAction"] == "Copy";
            work_on_text(ctx, &shortcut.steps, copies).await?;
            library::used(ctx, id).await?;
        }
    }
    Ok(json!(true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_menu_stays_within_the_limit_of_the_app() {
        let own: Vec<Shortcut> = (0..200)
            .map(|at| Shortcut { id: format!("user-{at}"), name: format!("Мой {at}"), tags: vec!["Other".into()], ..Shortcut::default() })
            .collect();
        let (items, actions) = menu(&own, &library::builtin(), &json!({}), 1);
        let count: usize = items.iter().map(|item| 1 + item["items"].as_array().map_or(0, Vec::len)).sum();
        assert!(count <= 128 && actions.len() > 100, "{count}");
        let (items, _) = menu(&[], &library::builtin(), &json!({"markdown": false, "time": false}), 1);
        let groups: Vec<&str> = items.iter().filter(|i| i["kind"] == "submenu").map(|i| ui::text(i, "title")).collect();
        assert_eq!(groups, ["Annotation", "Case", "Coder", "Deletion", "Format"]);
    }
}
