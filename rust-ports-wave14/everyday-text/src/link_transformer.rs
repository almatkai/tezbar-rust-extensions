//! Link Transformer: saved links, and JavaScript actions that change a link before it opens.
mod script;

use crate::shared;
use serde_json::{json, Value};
use std::path::PathBuf;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const STORE: &str = "links";
const ROWS: usize = 100;

/// Where the Raycast extension kept its data. It is read once and never changed.
fn old_file() -> Option<PathBuf> {
    #[cfg(feature = "fixture-network")]
    let home = std::env::var_os("TEZBAR_W14_HOME").map(PathBuf::from);
    #[cfg(not(feature = "fixture-network"))]
    let home = dirs::home_dir();
    Some(home?.join("raycast-link-transformer-data.json"))
}

fn read_old() -> Value {
    let read = || {
        let path = old_file()?;
        if std::fs::metadata(&path).ok()?.len() > 5 * 1024 * 1024 {
            return None;
        }
        let bytes = std::fs::read(path).ok()?;
        serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes)).ok()
    };
    read().unwrap_or_default()
}

/// Keeps what can be used and gives every entry its own id.
fn tidy(raw: &Value) -> Value {
    let entries = |key: &str| raw[key].as_array().cloned().unwrap_or_default().into_iter().enumerate();
    let links: Vec<_> = entries("links")
        .filter(|(_, link)| !ui::text(link, "url").is_empty())
        .map(|(at, link)| json!({"id": format!("l{at}"), "url": link["url"], "aliases": shared::strings(&link["aliases"])}))
        .collect();
    let actions: Vec<_> = entries("actions")
        .filter(|(_, action)| !ui::text(action, "code").is_empty())
        .map(|(at, action)| {
            let name = ui::clean_line(ui::text(&action, "name"), 200);
            let mut entry = json!({"id": format!("a{at}"), "name": if name.is_empty() { "Unnamed" } else { &name }, "code": action["code"]});
            if let Some(shortcut) = shortcut(&action["shortcut"]["modifiers"], ui::text(&action["shortcut"], "key")) {
                entry["shortcut"] = shortcut;
            }
            entry
        })
        .collect();
    json!({"links": links, "actions": actions})
}

/// Raycast knows more names for the same keys. `None` if the shortcut cannot work here.
fn shortcut(modifiers: &Value, key: &str) -> Option<Value> {
    let mut known: Vec<&str> = vec![];
    for name in shared::strings(modifiers) {
        let name = match name.as_str() {
            "alt" | "opt" => "opt",
            "cmd" | "windows" if cfg!(target_os = "macos") => "cmd",
            "cmd" | "windows" | "ctrl" => "ctrl",
            "shift" => "shift",
            _ => return None,
        };
        if !known.contains(&name) {
            known.push(name);
        }
    }
    let key = key.to_lowercase();
    let simple = key.len() == 1 && key.chars().all(|c| c.is_ascii_alphanumeric());
    (simple && !known.is_empty()).then(|| json!({"modifiers": known, "key": key}))
}

fn modifier_names() -> Vec<(&'static str, &'static str)> {
    if cfg!(target_os = "macos") {
        vec![("cmd", "Cmd"), ("ctrl", "Ctrl"), ("opt", "Opt"), ("shift", "Shift")]
    } else {
        vec![("ctrl", "Ctrl"), ("opt", "Alt"), ("shift", "Shift")]
    }
}

fn shortcut_text(shortcut: &Value) -> Option<String> {
    let used = shared::strings(&shortcut["modifiers"]);
    let mut parts: Vec<String> =
        modifier_names().into_iter().filter(|(id, _)| used.iter().any(|m| m == id)).map(|(_, name)| name.to_owned()).collect();
    parts.push(shortcut["key"].as_str()?.to_uppercase());
    Some(parts.join("+"))
}

async fn load(ctx: &ExtensionContext) -> Result<Value, String> {
    let data = sdk::read_store(ctx, STORE).await?;
    if data["links"].is_array() && data["actions"].is_array() {
        return Ok(data);
    }
    let first = tokio::task::spawn_blocking(|| tidy(&read_old())).await.map_err(|_| "The saved links could not be read")?;
    let saved = first.clone();
    sdk::update_store(ctx, STORE, move |store| {
        *store = saved;
        Ok(())
    })
    .await?;
    Ok(first)
}

/// Adds the entry, or replaces the one with the same id.
async fn save(ctx: &ExtensionContext, list: &'static str, id: &str, mut entry: Value) -> Result<(), String> {
    load(ctx).await?;
    let id = id.to_owned();
    sdk::update_store(ctx, STORE, move |store| {
        let entries = store[list].as_array_mut().ok_or("The saved links are damaged")?;
        if id.is_empty() {
            let mut stamp = chrono::Utc::now().timestamp_millis();
            while entries.iter().any(|e| ui::text(e, "id").parse() == Ok(stamp)) {
                stamp += 1;
            }
            entry["id"] = json!(stamp.to_string());
            entries.push(entry);
            return Ok(());
        }
        let old = entries.iter_mut().find(|e| e["id"] == id.as_str()).ok_or("This entry no longer exists")?;
        entry["id"] = json!(id);
        *old = entry;
        Ok(())
    })
    .await
    .map(|_| ())
}

async fn delete(ctx: &ExtensionContext, list: &'static str, id: String) -> Result<(), String> {
    sdk::update_store(ctx, STORE, move |store| {
        if let Some(entries) = store[list].as_array_mut() {
            entries.retain(|e| e["id"] != id.as_str());
        }
        Ok(())
    })
    .await
    .map(|_| ())
}

fn find<'a>(data: &'a Value, list: &str, id: &str) -> Option<&'a Value> {
    data[list].as_array()?.iter().find(|e| e["id"] == id)
}

fn aliases(raw: &str) -> Vec<&str> {
    raw.split(',').map(str::trim).filter(|a| !a.is_empty()).collect()
}

fn found(entry: &Value, query: &str) -> bool {
    let mut text = [ui::text(entry, "url"), ui::text(entry, "name"), ui::text(entry, "code")].join(" ").to_lowercase();
    for alias in shared::strings(&entry["aliases"]) {
        text.push(' ');
        text.push_str(&alias.to_lowercase());
    }
    query.to_lowercase().split_whitespace().all(|word| text.contains(word))
}

fn row_actions(view: &mut ui::View, noun: &str, id: &Value) -> Vec<String> {
    let mut ids = vec![view.action(&format!("Edit {noun}"), "form", id.clone())];
    shared::shortcut(view, &["cmd"], "e");
    ids.push(view.action(&format!("Add {noun}"), "form", ""));
    shared::shortcut(view, &["cmd"], "n");
    ids.push(view.action(&format!("Delete {noun}"), "delete", id.clone()));
    if let Some(action) = view.actions.last_mut() {
        action["style"] = json!("destructive");
    }
    ids.push(view.action("Open Config File", "config", Value::Null));
    ids
}

fn list(state: &mut Value, data: &Value) -> Value {
    let links = state["list"] == "links";
    let (noun, title, hint) = if links {
        ("Link", "Links", "Search by address or alias")
    } else {
        ("Action", "Link Actions", "Search by name or code")
    };
    let query = ui::text(state, "query").to_owned();
    let mut view = ui::View::default();
    let empty = vec![];
    let entries = data[ui::text(state, "list")].as_array().unwrap_or(&empty);
    let matches: Vec<_> = entries.iter().filter(|e| found(e, &query)).collect();
    let mut rows = vec![];
    for entry in matches.iter().take(ROWS) {
        let id = ui::text(entry, "id");
        if !links {
            let ids = row_actions(&mut view, noun, &entry["id"]);
            let code = shared::shorten(&ui::clean_line(ui::text(entry, "code"), 400), 60);
            let keys = shortcut_text(&entry["shortcut"]);
            rows.push(ui::list_item(id, ui::text(entry, "name"), &code, keys.as_deref(), ids));
            continue;
        }
        let mut ids = vec![view.action("Open in Browser", "open", id)];
        for action in data["actions"].as_array().into_iter().flatten() {
            ids.push(view.action(ui::text(action, "name"), "transform", json!([id, action["id"]])));
            if let (Some(shown), Some(_)) = (view.actions.last_mut(), action["shortcut"]["key"].as_str()) {
                shown["shortcut"] = action["shortcut"].clone();
            }
        }
        ids.extend(row_actions(&mut view, noun, &entry["id"]));
        let names = shared::shorten(&shared::strings(&entry["aliases"]).join(", "), 200);
        rows.push(ui::list_item(id, &shared::shorten(ui::text(entry, "url"), 300), &names, None, ids));
    }
    let children = if rows.is_empty() {
        let ids = [view.action(&format!("Add {noun}"), "form", "")];
        let (title, about) = match (entries.is_empty(), links) {
            (false, _) => ("Nothing matches", "Try another word."),
            (_, true) => ("No links yet", "Save the links you open often and give them short aliases."),
            _ => ("No actions yet", "An action is a line of JavaScript that changes a link, like url + '?debug=1'."),
        };
        vec![ui::empty("List.EmptyView", title, about, &ids)]
    } else if matches.len() > ROWS {
        vec![ui::section(&format!("First {ROWS} of {}. Search to narrow down.", matches.len()), rows)]
    } else {
        rows
    };
    let props = json!({"filtering": false, "__hasServerSearch": true, "searchText": query, "searchBarPlaceholder": hint});
    view.finish(state, title, ui::node("List", props, children))
}

fn form(state: &mut Value, data: &Value) -> Value {
    let links = state["list"] == "links";
    let id = ui::text(state, "form").to_owned();
    let nothing = Value::Null;
    let entry = find(data, ui::text(state, "list"), &id).unwrap_or(&nothing);
    let mut view = ui::View::default();
    let title = format!("{} {}", if id.is_empty() { "Add" } else { "Edit" }, if links { "Link" } else { "Action" });
    let submit = view.submit(if id.is_empty() { &title } else { "Save Changes" }, "save", Value::Null);
    let mut children;
    if links {
        let names = shared::strings(&entry["aliases"]).join(", ");
        children = vec![
            shared::field("Form.TextField", "url", "Link", ui::text(entry, "url"), "https://example.com"),
            shared::field("Form.TextField", "aliases", "Aliases", &names, "docs, api, work"),
        ];
    } else {
        let with_shortcut = state["shortcut"].as_bool().unwrap_or(!entry["shortcut"].is_null());
        let toggle = view.callback("shortcut", Value::Null);
        children = vec![
            shared::field("Form.TextField", "name", "Name", ui::text(entry, "name"), "Open in debug mode"),
            shared::field("Form.TextArea", "code", "JavaScript", ui::text(entry, "code"), "url + '?debug=1'"),
            shared::description("", "The code gets the link as url and has to result in a new link. URL and URLSearchParams are available."),
            ui::node(
                "Form.Checkbox",
                json!({"id": "hasShortcut", "label": "Use a keyboard shortcut", "defaultValue": with_shortcut, "actionId": toggle}),
                vec![],
            ),
        ];
        children[1]["props"]["required"] = json!(true);
        if with_shortcut {
            let keys: Vec<String> = ('a'..='z').chain('0'..='9').map(String::from).collect();
            let names: Vec<String> = keys.iter().map(|key| key.to_uppercase()).collect();
            let choices = keys.iter().map(String::as_str).zip(names.iter().map(String::as_str));
            children.push(ui::node(
                "Form.TagPicker",
                json!({"id": "modifiers", "title": "Modifiers", "defaultValue": shared::strings(&entry["shortcut"]["modifiers"])}),
                shared::options("Form.TagPicker.Item", modifier_names().into_iter()),
            ));
            children.push(ui::node(
                "Form.Dropdown",
                json!({"id": "key", "title": "Key", "defaultValue": entry["shortcut"]["key"].as_str().unwrap_or("a")}),
                shared::options("Form.Dropdown.Item", choices),
            ));
        }
    }
    children[0]["props"]["required"] = json!(true);
    let mut props = json!({"actionIds": [submit]});
    if state["root"] != "form" {
        props["backActionId"] = json!(view.callback("back", Value::Null));
    }
    view.finish(state, &title, ui::node("Form", props, children))
}

/// What a submitted form describes.
fn entry_of(links: bool, values: &Value) -> Result<Value, String> {
    if links {
        let url = ui::text(values, "url").trim();
        if url.len() > 100_000 || web::safe_link(url).is_none() || Url::parse(url).is_err() {
            return Err("Enter a full link that starts with http:// or https://".into());
        }
        return Ok(json!({"url": url, "aliases": aliases(&ui::clean_line(ui::text(values, "aliases"), 10_000))}));
    }
    let (name, code) = (ui::clean_line(ui::text(values, "name"), 200), ui::text(values, "code").trim());
    if name.is_empty() || code.is_empty() {
        return Err("Enter a name and the code".into());
    }
    if code.len() > 100_000 {
        return Err("The code is too long. The limit is 100 KB.".into());
    }
    let mut entry = json!({"name": name, "code": code});
    if values["hasShortcut"] == true {
        entry["shortcut"] =
            shortcut(&values["modifiers"], ui::text(values, "key")).ok_or("Choose at least one modifier and a key for the shortcut")?;
    }
    Ok(entry)
}

fn show(state: &mut Value, data: &Value) -> Value {
    if state["form"].is_string() { form(state, data) } else { list(state, data) }
}

fn damaged(state: &mut Value, reason: &str) -> Value {
    let mut view = ui::View::default();
    let ids = [view.action("Open Config File", "config", Value::Null), view.action("Try Again", "again", Value::Null)];
    view.finish(state, "Link Transformer", ui::node("List", json!({}), vec![ui::empty("List.EmptyView", "The saved links cannot be read", reason, &ids)]))
}

async fn act(ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, state: &mut Value) -> CoreResult {
    let links = state["list"] == "links";
    let list = if links { "links" } else { "actions" };
    let noun = if links { "Link" } else { "Action" };
    let id = data.as_str().unwrap_or_default();
    match verb {
        "config" => {
            let path = shared::store_path(ctx, STORE);
            return shared::open_path(ctx, &path.to_string_lossy()).await;
        }
        "open" => {
            let saved = load(ctx).await?;
            let link = find(&saved, "links", id).ok_or("This link no longer exists")?;
            return ui::open_url(ctx, ui::text(link, "url")).await;
        }
        "transform" => {
            let saved = load(ctx).await?;
            let entry = |list, at: usize| find(&saved, list, data[at].as_str().unwrap_or_default()).cloned();
            let (link, action) = entry("links", 0).zip(entry("actions", 1)).ok_or("This link or action no longer exists")?;
            let name = ui::text(&action, "name").to_owned();
            let run = move || script::transform(ui::text(&action, "code"), ui::text(&link, "url"));
            let changed = tokio::task::spawn_blocking(run).await.map_err(|_| "The action could not run")?;
            let changed = changed.map_err(|reason| format!("{name}: {}", ui::clean_line(&reason, 300)))?;
            let safe = web::safe_link(&changed)
                .ok_or_else(|| format!("{name} did not make a web link: {}", shared::shorten(&ui::clean_line(&changed, 1000), 100)))?;
            return ui::open_url(ctx, &safe).await;
        }
        "form" => {
            state["form"] = json!(id);
            state["shortcut"] = Value::Null;
        }
        "back" => state["form"] = Value::Null,
        "shortcut" => state["shortcut"] = json!(payload["formValues"]["value"] == true),
        "save" => {
            let id = ui::text(state, "form").to_owned();
            save(ctx, list, &id, entry_of(links, &payload["formValues"])?).await?;
            (state["form"], state["root"]) = (Value::Null, Value::Null);
            let done = format!("{noun} {}", if id.is_empty() { "added" } else { "saved" });
            return Ok(shared::with_notice(show(state, &load(ctx).await?), &done, true));
        }
        "delete" => {
            let saved = load(ctx).await?;
            if let Some(entry) = find(&saved, list, id) {
                let name = shared::shorten(ui::text(entry, if links { "url" } else { "name" }), 200);
                if !shared::confirm(ctx, &format!("Delete this {}?", noun.to_lowercase()), &name, "Delete").await? {
                    return Ok(sdk::unchanged());
                }
                delete(ctx, list, id.to_owned()).await?;
            }
            return Ok(shared::with_notice(show(state, &load(ctx).await?), &format!("{noun} deleted"), true));
        }
        _ => {}
    }
    Ok(show(state, &load(ctx).await?))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        "extension:run-command" => {
            state["list"] = json!(if command == "list-actions" { "actions" } else { "links" });
            state["query"] = json!(ui::bounded(ui::text(payload, "searchText"), 1000));
            if command == "add-link" {
                (state["form"], state["root"]) = (json!(""), json!("form"));
            }
        }
        "extension:search-text-changed" => state["query"] = json!(ui::bounded(ui::text(payload, "searchText"), 1000)),
        "extension:invoke-action" => {
            if let Some((verb, data)) = ui::route(state, payload).filter(|(verb, _)| verb != "again") {
                return act(ctx, &verb, data, payload, state).await;
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(match load(ctx).await {
        Ok(data) => show(state, &data),
        Err(reason) => damaged(state, &reason),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raycast_data_is_cleaned_up() {
        let raw = json!({
            "links": [{"id": "1", "url": "https://a.dev", "aliases": ["я", 5]}, {"id": "1", "url": "https://b.dev"}, {"url": 5}, null],
            "actions": [
                {"name": " Debug\n", "code": "url", "shortcut": {"modifiers": ["alt", "shift", "alt"], "key": "D"}},
                {"code": "url", "shortcut": {"modifiers": ["cmd"], "key": "arrowUp"}},
                {"name": "No code"},
            ],
        });
        let data = tidy(&raw);
        assert_eq!(data["links"].as_array().unwrap().len(), 2);
        assert_ne!(data["links"][0]["id"], data["links"][1]["id"]);
        assert_eq!(data["links"][0]["aliases"], json!(["я"]));
        assert_eq!(data["actions"][0]["shortcut"], json!({"modifiers": ["opt", "shift"], "key": "d"}));
        assert_eq!(data["actions"][1], json!({"id": "a1", "name": "Unnamed", "code": "url"}));
        assert_eq!(data["actions"].as_array().unwrap().len(), 2);
        for broken in [json!(null), json!([1]), json!({"links": 5}), json!("👋")] {
            assert_eq!(tidy(&broken), json!({"links": [], "actions": []}));
        }
    }

    #[test]
    fn links_are_found_by_address_and_alias() {
        let link = json!({"url": "https://Example.com/Docs", "aliases": ["Работа", "api"]});
        for query in ["", "example", "работа", "API docs"] {
            assert!(found(&link, query), "{query}");
        }
        assert!(!found(&link, "example nope"));
    }

    #[test]
    fn forms_are_checked() {
        let link = entry_of(true, &json!({"url": " https://a.dev/я ", "aliases": "one, , two "})).unwrap();
        assert_eq!(link, json!({"url": "https://a.dev/я", "aliases": ["one", "two"]}));
        for url in ["", "a.dev", "file:///etc/hosts", "javascript:alert(1)", "https://"] {
            assert!(entry_of(true, &json!({"url": url})).is_err(), "{url}");
        }
        let mut action = json!({"name": "N", "code": "url", "hasShortcut": true, "modifiers": [], "key": "a"});
        assert!(entry_of(false, &action).is_err());
        action["modifiers"] = json!(["shift", "ctrl"]);
        assert_eq!(entry_of(false, &action).unwrap()["shortcut"]["key"], "a");
        assert!(entry_of(false, &json!({"name": " ", "code": "url"})).is_err());
    }
}
