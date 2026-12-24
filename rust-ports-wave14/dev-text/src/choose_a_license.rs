//! Choose a License: the licenses of choosealicense.com with their terms and full text.
use crate::shared;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web};

const API: &str = "https://api.github.com/licenses";
/// GitHub allows few anonymous requests per hour, and licenses hardly ever change.
const FRESH: i64 = 30 * 24 * 3600;
const STORE: &str = "licenses";

/// What sets a license apart, in a few words.
fn summary(key: &str) -> &'static str {
    match key {
        "agpl-3.0" => "Strong copyleft, also for network use",
        "gpl-2.0" | "gpl-3.0" => "Strong copyleft",
        "lgpl-2.1" | "lgpl-3.0" => "Copyleft for the library only",
        "mpl-2.0" => "Copyleft per file",
        "epl-2.0" => "Weak copyleft for business use",
        "apache-2.0" => "Permissive, with a patent grant",
        "mit" => "Short and permissive",
        "bsd-2-clause" | "bsd-3-clause" => "Permissive",
        "bsl-1.0" => "Permissive, no notice in binaries",
        "cc0-1.0" => "Public domain dedication",
        "unlicense" => "Public domain, no conditions",
        _ => "",
    }
}

fn valid(key: &str) -> bool {
    !key.is_empty() && key.len() < 60 && key.bytes().all(|b| b.is_ascii_alphanumeric() || b"-.".contains(&b))
}

async fn fetch(url: &str) -> Result<Value, String> {
    let reply = web::Request::get(url).header("Accept", "application/vnd.github+json").send().await?;
    if matches!(reply.status, 403 | 429) {
        return Err("GitHub allows only a few requests per hour and has paused them. Try again later.".into());
    }
    reply.success()?.json()
}

/// A saved answer that is young enough, a new one, or as a last resort an old one.
async fn cached(ctx: &ExtensionContext, slot: &str, url: &str, usable: fn(&Value) -> bool) -> Result<Value, String> {
    let mut store = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let known = store[slot]["data"].take();
    let now = chrono::Utc::now().timestamp();
    let age = now - store[slot]["at"].as_i64().unwrap_or(0);
    if usable(&known) && (0..FRESH).contains(&age) {
        return Ok(known);
    }
    let answer = fetch(url).await.and_then(|data| if usable(&data) { Ok(data) } else { Err("GitHub's answer could not be read".into()) });
    let data = match answer {
        Ok(data) => data,
        Err(_) if usable(&known) => return Ok(known),
        Err(error) => return Err(error),
    };
    let (slot, copy) = (slot.to_owned(), data.clone());
    let saved = sdk::update_store(ctx, STORE, move |store| {
        store[slot] = json!({"data": copy, "at": now});
        Ok(())
    });
    // Without the copy the next visit asks GitHub again.
    let _ = saved.await;
    Ok(data)
}

async fn licenses(ctx: &ExtensionContext) -> Result<Vec<(String, String, String)>, String> {
    let usable = |data: &Value| data.as_array().is_some_and(|rows| !rows.is_empty());
    let data = cached(ctx, "list", &format!("{API}?per_page=100"), usable).await?;
    let read = |row: &Value| {
        let key = ui::text(row, "key").to_owned();
        valid(&key).then(|| (key, ui::clean_line(ui::text(row, "name"), 200), ui::clean_line(ui::text(row, "spdx_id"), 60)))
    };
    let mut list: Vec<_> = data.as_array().into_iter().flatten().take(200).filter_map(read).collect();
    // GitHub knows this one but leaves it out of its list.
    if !list.iter().any(|(key, ..)| key == "lgpl-3.0") {
        let at = list.iter().position(|(key, ..)| key == "lgpl-2.1").map_or(list.len(), |at| at + 1);
        list.insert(at, ("lgpl-3.0".into(), "GNU Lesser General Public License v3.0".into(), "LGPL-3.0".into()));
    }
    Ok(list)
}

fn failed(state: &mut Value, title: &str, reason: &str, back: bool) -> Value {
    let mut view = View::default();
    let actions = [view.action("Refresh", "refresh", Value::Null)];
    let markdown = format!("# {title}\n\n{reason}\n\nPress Refresh to try again.");
    let mut props = json!({"markdown": markdown, "actionIds": actions});
    if back {
        props["backActionId"] = json!(view.callback("back", Value::Null));
    }
    shared::finish(view, state, "Choose a License", ui::node("Detail", props, vec![]))
}

async fn list(ctx: &ExtensionContext, state: &mut Value) -> Value {
    state["open"] = Value::Null;
    let rows = match licenses(ctx).await {
        Ok(rows) => rows,
        Err(reason) => return failed(state, "Could not load the licenses", &reason, false),
    };
    let mut view = View::default();
    let row = |(key, name, id): &(String, String, String)| {
        let page = format!("https://choosealicense.com/licenses/{key}/");
        let actions = vec![view.action("Show Details", "open", key.as_str()), view.action("Open in Browser", "browse", page)];
        let mut row = ui::list_item(key, name, summary(key), Some(id), actions);
        row["props"]["keywords"] = json!([key, id]);
        row
    };
    let rows = rows.iter().map(row).collect();
    let props = json!({"navigationTitle": "Choose a License", "searchBarPlaceholder": "Search licenses"});
    shared::finish(view, state, "Choose a License", ui::node("List", props, rows))
}

/// `commercial-use` as `Commercial use`.
fn terms(rows: &Value) -> String {
    let readable = |term: &str| {
        let term = ui::clean_line(term, 80).replace("--", ": ").replace('-', " ");
        let mut chars = term.chars();
        chars.next().map(|first| first.to_uppercase().chain(chars).collect::<String>()).unwrap_or_default()
    };
    let terms: Vec<String> = rows.as_array().into_iter().flatten().filter_map(Value::as_str).take(30).map(readable).collect();
    if terms.is_empty() { "None".into() } else { terms.join(", ") }
}

async fn license(ctx: &ExtensionContext, state: &mut Value, key: &str) -> Value {
    state["open"] = json!(key);
    let usable = |data: &Value| !ui::text(data, "body").trim().is_empty();
    let data = match cached(ctx, key, &format!("{API}/{key}"), usable).await {
        Ok(data) => data,
        Err(reason) => return failed(state, "Could not load this license", &reason, true),
    };
    let mut view = View::default();
    let (name, body) = (ui::clean_line(ui::text(&data, "name"), 200), ui::text(&data, "body"));
    let page = format!("https://choosealicense.com/licenses/{key}/");
    let actions = [
        view.action("Copy License Text", "copy", body),
        view.action("Paste License Text", "paste", body),
        view.action("Open in Browser", "browse", page.as_str()),
    ];
    let mut markdown = format!("# {}\n\n{}", ui::escape_markdown(&name), ui::escape_markdown(ui::text(&data, "description")));
    let how = ui::text(&data, "implementation");
    if !how.is_empty() {
        markdown.push_str(&format!("\n\n**How to use it:** {}", ui::escape_markdown(how)));
    }
    markdown.push_str(&format!("\n\n---\n\n{}", shared::fence(&shared::short(body, 200_000), "")));
    let back = view.callback("back", Value::Null);
    let mut root = ui::node("Detail", json!({"navigationTitle": name, "markdown": markdown, "actionIds": actions, "backActionId": back}), vec![]);
    let mut rows = vec![("License", ui::clean_line(ui::text(&data, "spdx_id"), 60))];
    if !summary(key).is_empty() {
        rows.push(("In Short", summary(key).to_owned()));
    }
    rows.extend([("Allows", terms(&data["permissions"])), ("Requires", terms(&data["conditions"])), ("Excludes", terms(&data["limitations"]))]);
    root["metadata"] = shared::labels("Detail", &rows);
    let link = json!({"title": "choosealicense.com", "text": name, "target": page});
    if let Some(rows) = root["metadata"]["children"].as_array_mut() {
        rows.push(ui::node("Detail.Metadata.Link", link, vec![]));
    }
    shared::finish(view, state, "Choose a License", root)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:run-command" {
        *state = json!({});
        return Ok(list(ctx, state).await);
    }
    if op != "extension:invoke-action" {
        return Ok(sdk::unchanged());
    }
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    let text = data.as_str().unwrap_or_default();
    let key = if verb == "open" { text.to_owned() } else { ui::text(state, "open").to_owned() };
    match verb.as_str() {
        "browse" => ui::open_url(ctx, text).await,
        "copy" => ui::copy_text(ctx, text, "Copied the license text").await,
        "paste" => shared::paste(ctx, text).await,
        "back" => Ok(list(ctx, state).await),
        _ if key.is_empty() => Ok(list(ctx, state).await),
        _ => Ok(license(ctx, state, &key).await),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terms_are_readable() {
        assert_eq!(terms(&json!(["commercial-use", "include-copyright--source", 5])), "Commercial use, Include copyright: source");
        assert_eq!(terms(&Value::Null), "None");
    }

    #[test]
    fn only_plain_keys_go_into_an_address() {
        assert!(valid("lgpl-3.0") && !valid("") && !valid("../x") && !valid("a?b") && !valid("é"));
    }
}
