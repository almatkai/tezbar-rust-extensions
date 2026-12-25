//! Thock: switches the keyboard sounds of the app Thock and chooses a sound pack. macOS only.
//!
//! The app makes the sounds and runs by itself. Its tool `thock-cli` only hands it an order, so
//! nothing of this extension has to stay alive.
use crate::shared::{self, Step};
use serde_json::{json, Value};
use std::{collections::BTreeMap, path::PathBuf, process::Stdio, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{tool, ui::{self, View}};

const TITLE: &str = "Select Switch Set";
const STORE: &str = "thock";
/// Homebrew's folder on Apple Silicon and on Intel.
const PLACES: [&str; 2] = ["/opt/homebrew/bin/thock-cli", "/usr/local/bin/thock-cli"];
const MISSING: &str = "thock-cli was not found. Install Thock with: brew install --cask kamillobinski/thock/thock";
const LARGEST: usize = 1024 * 1024;

struct Pack {
    id: String,
    name: String,
    brand: String,
    author: String,
}

/// The sound packs for the keyboard; Thock also has some for the mouse.
fn packs(output: &str) -> Vec<Pack> {
    let all: Value = serde_json::from_str(output).unwrap_or_default();
    let read = |pack: &Value| {
        let text = |key: &str| ui::clean_line(ui::text(pack, key), 200);
        let pack = (pack["category"] != "mouse").then(|| Pack { id: text("id"), name: text("name"), brand: text("brand"), author: text("author") });
        // An id that looks like an option must not reach the tool.
        pack.filter(|pack| !pack.id.is_empty() && !pack.id.starts_with('-') && !pack.name.is_empty())
    };
    let mut packs: Vec<Pack> = shared::list(&all).iter().filter_map(read).take(1000).collect();
    packs.sort_by_key(|pack| (pack.brand.to_lowercase(), pack.author.to_lowercase(), pack.name.to_lowercase()));
    packs
}

async fn run(arguments: &[&str]) -> Result<String, String> {
    let tool: PathBuf = PLACES.iter().map(|path| tool::system(path)).find(|path| path.is_file()).ok_or(MISSING)?;
    let mut command = tokio::process::Command::new(tool);
    command.args(arguments).stdin(Stdio::null()).stderr(Stdio::piped()).stdout(Stdio::piped()).kill_on_drop(true);
    // Without a reader at the other end the tool would wait for ever.
    let done = tokio::time::timeout(Duration::from_secs(8), command.output())
        .await
        .map_err(|_| "Thock did not take the order. Check that the app is running.")?
        .map_err(|_| "thock-cli could not be started")?;
    let output = String::from_utf8_lossy(done.stdout.get(..LARGEST).unwrap_or(&done.stdout)).into_owned();
    if done.status.success() {
        return Ok(output);
    }
    if output.contains("pipe not found") {
        return Err("Thock is not running. Open the app and try again.".into());
    }
    let said = ui::clean_line(&format!("{output} {}", String::from_utf8_lossy(&done.stderr)), 300);
    Err(if said.is_empty() { "thock-cli failed without a reason".into() } else { format!("thock-cli: {said}") })
}

async fn keep(ctx: &ExtensionContext, key: &'static str, value: Value) -> Result<(), String> {
    let change = move |store: &mut Value| {
        if let Some(store) = store.as_object_mut() {
            store.insert(key.into(), value);
        }
        Ok(())
    };
    sdk::update_store(ctx, STORE, change).await.map(|_| ()).map_err(|_| "Thock got the order, but Tezbar could not remember it".into())
}

/// Thock does not tell whether it is on, so the last order is remembered. The first one turns it on.
async fn toggle(ctx: &ExtensionContext) -> CoreResult {
    let on = sdk::read_store(ctx, STORE).await.unwrap_or_default()["enabled"] != true;
    run(&["set-enabled", if on { "true" } else { "false" }]).await?;
    keep(ctx, "enabled", json!(on)).await?;
    Ok(sdk::no_view(if on { "Thock is now enabled" } else { "Thock is now disabled" }))
}

async fn draw(ctx: &ExtensionContext, state: &mut Value) -> Value {
    let output = match run(&["ls", "--json"]).await {
        Ok(output) => output,
        Err(error) => return shared::failed(state, TITLE, &error),
    };
    let (all, query) = (packs(&output), ui::text(&shared::top(state), "q").trim().to_lowercase());
    let selected = sdk::read_store(ctx, STORE).await.unwrap_or_default()["pack"].take();
    let mut view = View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut brands: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for pack in all.iter().filter(|pack| pack.name.to_lowercase().contains(&query)).take(300) {
        let actions = [view.action("Select", "select", json!({"id": pack.id, "name": pack.name, "brand": pack.brand, "author": pack.author})), refresh.clone()];
        let mark = if selected == pack.id.as_str() { "Selected".to_owned() } else { String::new() };
        brands.entry(pack.brand.clone()).or_default().push(shared::row(&pack.id, &pack.name, &format!("Author: {}", pack.author), &[mark], &actions));
    }
    let mut rows: Vec<Value> = brands.into_iter().map(|(brand, rows)| ui::section(&brand, rows)).collect();
    if rows.is_empty() {
        let (title, text) = if all.is_empty() {
            ("No sound packs", "Install a keyboard sound pack in Thock, then refresh this list.")
        } else {
            ("No sound pack has this name", "Try another name.")
        };
        rows.push(ui::empty("List.EmptyView", title, text, std::slice::from_ref(&refresh)));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search sound packs", "actionIds": [refresh]}), rows);
    shared::finish(state, view, TITLE, root)
}

async fn choose(ctx: &ExtensionContext, state: &mut Value, pack: &Value) -> CoreResult {
    run(&["set-soundpack", ui::text(pack, "id")]).await?;
    let kept = keep(ctx, "pack", pack["id"].clone()).await;
    let said = format!("Selected {} from {} ({})", ui::text(pack, "name"), ui::text(pack, "brand"), ui::text(pack, "author"));
    let view = draw(ctx, state).await;
    Ok(match kept {
        Ok(()) => shared::with_notice(view, &said, true),
        Err(error) => shared::with_notice(view, &error, false),
    })
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if !cfg!(target_os = "macos") {
        return Err("Thock exists only for macOS".into());
    }
    if command == "toggleThock" {
        return if op == "extension:run-command" { toggle(ctx).await } else { Ok(sdk::unchanged()) };
    }
    match shared::step(ctx, op, payload, state, json!({"q": ""})).await? {
        Step::Done(reply) => Ok(reply),
        Step::Other => match ui::route(state, payload) {
            Some((verb, pack)) if verb == "select" => choose(ctx, state, &pack).await,
            _ => Ok(draw(ctx, state).await),
        },
        Step::Show(_) => Ok(draw(ctx, state).await),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_usable_keyboard_packs_are_listed() {
        let output = json!([
            {"id": "b", "name": "Топре", "brand": "Topre", "author": "x", "category": "keyboard"},
            {"id": "a", "name": "Blue", "brand": "alps", "author": "y", "category": "keyboard"},
            {"id": "c", "name": "Click", "brand": "Mouse", "author": "z", "category": "mouse"},
            {"id": "--brand", "name": "Trick", "brand": "x", "author": "x", "category": "keyboard"},
            {"id": "d"}, 7,
        ]);
        let found: Vec<String> = packs(&output.to_string()).into_iter().map(|pack| pack.id).collect();
        assert_eq!(found, ["a", "b"]);
        assert!(packs("No soundpacks directory found at: /x").is_empty() && packs("{}").is_empty());
    }
}
