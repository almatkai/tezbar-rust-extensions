//! Bookmarks in Keep.md: search, edit, archive and save.
use crate::shared::{self, Failure, ACTION, MORE, REFRESH, RUN, SEARCH};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, node, View};
use tezbar_port_kit::web::Request;

const API: &str = "https://keep.md/api";
const VERSION: &str = "2026-08-24";
const PAGE: usize = 50;
/// Rows kept on screen; more than anyone scrolls through.
const MOST: usize = 1000;
const GUIDE: &str = "https://keep.md/docs/api-keys";

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let title = if command == "save-bookmark" { "Save Bookmark" } else { "Search Bookmarks" };
    let key = match shared::key(payload, "apiKey", "Keep.md API key") {
        Ok(key) => key,
        Err(problem) => return without_key(ctx, op, payload, state, title, &problem).await,
    };
    if op == ACTION {
        let Some((verb, data)) = ui::route(state, payload) else {
            return Ok(sdk::unchanged());
        };
        if let Some(reply) = shared::common(ctx, &verb, &data).await {
            return reply;
        }
        return match verb.as_str() {
            "save" => save(payload, state, &key).await,
            "again" => save_form(ctx, state, false).await,
            "edit" => Ok(edit_form(state, &data)),
            "update" => {
                update(&key, &data, payload).await?;
                reload(&key, state).await.map(|reply| shared::with_toast(reply, true, "Bookmark updated"))
            }
            "archive" => archive(ctx, &key, &data, state).await,
            "check" => Ok(check(&key, state).await),
            "refresh" if state["screen"] == "check" => Ok(check(&key, state).await),
            "back" => Ok(show(state)),
            _ if command == "save-bookmark" => save_form(ctx, state, true).await,
            _ => reload(&key, state).await,
        };
    }
    match (command, op) {
        ("save-bookmark", RUN) => save_form(ctx, state, true).await,
        ("save-bookmark", REFRESH) if state["screen"] == "setup" => save_form(ctx, state, true).await,
        (_, RUN) => {
            *state = json!({"query": "", "items": []});
            reload(&key, state).await
        }
        // A form or a finished save stays as it is.
        (_, REFRESH) if state["screen"] == "list" || state["screen"] == "setup" => reload(&key, state).await,
        (_, SEARCH) => {
            let query = ui::bounded(ui::text(payload, "searchText").trim(), 500);
            if !query.is_empty() {
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            state["query"] = json!(query);
            reload(&key, state).await
        }
        (_, MORE) if state["more"] == true => {
            more(&key, state).await?;
            Ok(show(state))
        }
        _ => Ok(sdk::unchanged()),
    }
}

async fn without_key(
    ctx: &ExtensionContext,
    op: &str,
    payload: &Value,
    state: &mut Value,
    title: &str,
    problem: &str,
) -> CoreResult {
    if op == ACTION {
        if let Some((verb, data)) = ui::route(state, payload) {
            if let Some(reply) = shared::common(ctx, &verb, &data).await {
                return reply;
            }
        }
    }
    let text = format!("{problem}\n\nKeep.md creates keys under Settings, Connections, API and agents.");
    let reply = shared::setup(state, title, &text, Some(GUIDE));
    state["screen"] = json!("setup");
    Ok(reply)
}

// ---------------------------------------------------------------- service

fn request(method: reqwest::Method, path: &str, key: &str) -> Request {
    Request::new(method, format!("{API}{path}"))
        .bearer(key)
        .header("Keep-API-Version", VERSION)
        .header("Accept", "application/json")
}

async fn post(path: &str, key: &str, body: Value) -> Result<Value, Failure> {
    let request = request(reqwest::Method::POST, path, key).body(tezbar_port_kit::web::Body::Json(body));
    shared::fetch(request, "Keep.md", &[key]).await.map_err(plan_hint)
}

/// Keep.md answers 403 both for a key without the right and for a plan without the feature.
fn plan_hint(mut failure: Failure) -> Failure {
    if failure.status == 403 {
        failure.text = "Keep.md refused access. The key may lack the right for this, or your plan may not include it.".into();
    }
    failure
}

async fn page(key: &str, query: &str, offset: usize) -> Result<Vec<Value>, String> {
    let path = if query.is_empty() {
        format!("/items?limit={PAGE}&offset={offset}")
    } else {
        format!("/items/search?limit={PAGE}&offset={offset}&q={}", sdk::encode_component(query))
    };
    let answer = shared::fetch(request(reqwest::Method::GET, &path, key), "Keep.md", &[key]).await.map_err(plan_hint)?;
    let items = answer["items"].as_array().ok_or("Keep.md sent an answer without bookmarks. Try again later.")?;
    Ok(items.iter().filter_map(slim).collect())
}

/// Only what the list and the edit form show.
fn slim(item: &Value) -> Option<Value> {
    let id = shared::plain(&item["id"]);
    if id.is_empty() {
        return None;
    }
    let names = if shared::list(&item["tags"]).is_empty() { &item["tagSlugs"] } else { &item["tags"] };
    let tags: Vec<String> =
        shared::list(names).iter().filter_map(Value::as_str).map(|tag| ui::clean_line(tag, 200)).collect();
    Some(json!({
        "id": id,
        "title": ui::clean_line(ui::text(item, "title"), 500),
        "url": ui::text(item, "url"),
        "place": ui::clean_line(ui::text(item, "collectionName"), 100),
        "tags": tags,
    }))
}

// ---------------------------------------------------------------- the list

async fn reload(key: &str, state: &mut Value) -> CoreResult {
    state["screen"] = json!("list");
    match page(key, ui::text(state, "query"), 0).await {
        Ok(items) => {
            state["more"] = json!(items.len() >= PAGE);
            state["offset"] = json!(PAGE);
            state["items"] = json!(items);
            state["error"] = Value::Null;
        }
        Err(text) => {
            state["items"] = json!([]);
            state["more"] = json!(false);
            state["error"] = json!(text);
        }
    }
    Ok(show(state))
}

async fn more(key: &str, state: &mut Value) -> Result<(), String> {
    let offset = state["offset"].as_u64().unwrap_or_default() as usize;
    let found = page(key, ui::text(state, "query"), offset).await?;
    let full = found.len() >= PAGE;
    let items = state["items"].as_array_mut().ok_or("Refresh the list")?;
    for item in found {
        // The list can shift between two pages when something was saved meanwhile.
        if !items.iter().any(|known| known["id"] == item["id"]) {
            items.push(item);
        }
    }
    let room = items.len() < MOST;
    state["more"] = json!(full && room);
    state["offset"] = json!(offset + PAGE);
    Ok(())
}

fn show(state: &mut Value) -> Value {
    state["screen"] = json!("list");
    let mut view = View::default();
    let refresh = view.action("Refresh Bookmarks", "refresh", Value::Null);
    let mut rows = vec![];
    if let Some(problem) = state["error"].as_str() {
        let ids = [
            refresh,
            view.action("Diagnose Connection", "check", Value::Null),
            view.action("Open Settings", "settings", Value::Null),
            view.action("Open API Key Guide", "open", GUIDE),
        ];
        rows.push(ui::empty("List.EmptyView", "Could not load bookmarks", problem, &ids));
    } else if shared::list(&state["items"]).is_empty() {
        let hint = "Try another search, or save an address with Save Bookmark.";
        rows.push(ui::empty("List.EmptyView", "No bookmarks found", hint, &[refresh]));
    } else {
        for item in shared::list(&state["items"]) {
            rows.push(row(&mut view, item, &refresh));
        }
    }
    let root = node(
        "List",
        json!({
            "searchBarPlaceholder": "Search Keep.md bookmarks",
            "__hasServerSearch": true,
            "filtering": false,
            "pagination": {"hasMore": state["more"] == true},
        }),
        rows,
    );
    view.finish(state, "Search Bookmarks", root)
}

fn row(view: &mut View, item: &Value, refresh: &str) -> Value {
    let (title, url) = (ui::text(item, "title"), ui::text(item, "url"));
    let mut ids = vec![];
    if !url.is_empty() {
        ids.push(view.action("Open Original Page", "open", url));
        ids.push(view.action("Copy Address", "copy", url));
    }
    let edit = view.action("Edit Bookmark", "edit", item.clone());
    shared::shortcut(view, &edit, "e", &["cmd"]);
    let archive = view.action("Archive Bookmark", "archive", json!({"id": item["id"], "title": item["title"]}));
    shared::destructive(view, &archive);
    ids.extend([edit, archive, refresh.to_owned()]);
    let name = [title, url, "Untitled item"].into_iter().find(|text| !text.is_empty()).unwrap_or_default();
    let mut row = ui::list_item(ui::text(item, "id"), name, url, None, ids);
    row["props"]["icon"] = json!("Link");
    let mut marks: Vec<Value> = shared::list(&item["tags"]).iter().take(3).map(|tag| json!({"tag": tag})).collect();
    if !ui::text(item, "place").is_empty() {
        marks.push(json!({"text": item["place"]}));
    }
    row["props"]["accessories"] = json!(marks);
    row
}

// ---------------------------------------------------------------- changes

fn edit_form(state: &mut Value, item: &Value) -> Value {
    state["screen"] = json!("edit");
    let tags: Vec<&str> = shared::list(&item["tags"]).iter().filter_map(Value::as_str).collect();
    let mut view = View::default();
    view.submit("Save Changes", "update", item["id"].clone());
    let back = view.action("Back Without Saving", "back", Value::Null);
    let fields = vec![
        shared::required(shared::input("Form.TextField", "title", "Title", ui::text(item, "title"), "")),
        shared::info(shared::input("Form.TextField", "tags", "Tags", &tags.join(", "), ""), "Put a comma between tags."),
    ];
    view.finish(state, "Edit Bookmark", node("Form", json!({"backActionId": back}), fields))
}

fn split_tags(text: &str) -> Vec<String> {
    shared::unique(text.split(',').map(|tag| ui::clean_line(tag, 200)))
}

async fn update(key: &str, id: &Value, payload: &Value) -> Result<(), String> {
    let title = shared::typed(payload, "title");
    if title.is_empty() {
        return Err("The title cannot be empty".into());
    }
    let path = format!("/items/{}", sdk::encode_component(&shared::plain(id)));
    let body = json!({"title": title, "tags": split_tags(&shared::typed(payload, "tags"))});
    post(&path, key, body).await.map(|_| ()).map_err(|failure| failure.notice())
}

async fn archive(ctx: &ExtensionContext, key: &str, item: &Value, state: &mut Value) -> CoreResult {
    let name = [ui::text(item, "title"), "This bookmark"].into_iter().find(|text| !text.is_empty()).unwrap_or_default();
    let message = format!("“{}” will be moved to the archive of Keep.md.", shared::shorten(name, 100));
    if !shared::confirm(ctx, "Archive this bookmark?", &message, "Archive").await? {
        return Ok(sdk::unchanged());
    }
    let answer = post("/items/archive", key, json!({"ids": [item["id"]]})).await.map_err(|failure| failure.notice())?;
    if answer["archived"] == 0 {
        return Err("Keep.md did not archive this bookmark. Refresh the list; it may be archived already.".into());
    }
    let reply = reload(key, state).await?;
    Ok(shared::with_toast(reply, true, "Bookmark archived"))
}

/// Which parts of the API this key may use. Neither the key nor any content is shown.
async fn check(key: &str, state: &mut Value) -> Value {
    state["screen"] = json!("check");
    let mut lines = vec!["# Connection check".to_owned(), String::new()];
    for (path, name) in [("/me", "Your account"), ("/items?limit=1", "Saved items")] {
        let result = shared::call(request(reqwest::Method::GET, path, key), "Keep.md", &[key]).await.map_err(plan_hint);
        let verdict = match result {
            Ok(_) => "works".to_owned(),
            Err(failure) => ui::escape_markdown(&failure.text),
        };
        lines.push(format!("- **{name}**: {verdict}"));
    }
    lines.push("\nIf only the saved items are refused, the key is right but lacks access to them.".into());
    let mut view = View::default();
    view.action("Check Again", "refresh", Value::Null);
    let back = view.action("Back to Bookmarks", "back", Value::Null);
    view.action("Open Settings", "settings", Value::Null);
    view.action("Open API Key Guide", "open", GUIDE);
    let mut root = shared::detail(lines.join("\n"), vec![]);
    root["props"]["backActionId"] = json!(back);
    view.finish(state, "Connection Check", root)
}

// ---------------------------------------------------------------- saving

fn web_address(text: &str) -> Option<String> {
    let text = text.trim();
    if text.chars().any(char::is_whitespace) {
        return None;
    }
    let url = url::Url::parse(text).ok()?;
    (matches!(url.scheme(), "http" | "https") && url.host_str().is_some()).then(|| url.into())
}

async fn save_form(ctx: &ExtensionContext, state: &mut Value, fill: bool) -> CoreResult {
    // Only an address is taken from the clipboard, never other text.
    let address = if fill { web_address(&shared::clipboard(ctx).await).unwrap_or_default() } else { String::new() };
    *state = json!({"screen": "form"});
    let mut view = View::default();
    view.submit("Save to Keep.md", "save", Value::Null);
    let fields = vec![
        shared::required(shared::input("Form.TextField", "url", "Address", &address, "https://example.com/article")),
        shared::input("Form.TextField", "title", "Title", "", "Optional"),
        shared::info(shared::input("Form.TextField", "tags", "Tags", "", "Optional"), "Put a comma between tags."),
    ];
    Ok(view.finish(state, "Save Bookmark", node("Form", json!({}), fields)))
}

async fn save(payload: &Value, state: &mut Value, key: &str) -> CoreResult {
    let address = web_address(&shared::typed(payload, "url"))
        .ok_or("Enter an address that starts with http:// or https://")?;
    // A bookmark that was saved without its details is not saved a second time.
    let id = if state["saved"]["url"] == address.as_str() {
        shared::plain(&state["saved"]["id"])
    } else {
        let answer = post("/ingest", key, json!({"url": address})).await.map_err(|failure| failure.notice())?;
        shared::plain(&answer["id"])
    };
    let mut details = json!({});
    let (title, tags) = (shared::typed(payload, "title"), split_tags(&shared::typed(payload, "tags")));
    if !title.is_empty() {
        details["title"] = json!(title);
    }
    if !tags.is_empty() {
        details["tags"] = json!(tags);
    }
    if details != json!({}) {
        let result = if id.is_empty() {
            Err("Keep.md did not say which bookmark it created.".to_owned())
        } else {
            let path = format!("/items/{}", sdk::encode_component(&id));
            post(&path, key, details).await.map(|_| ()).map_err(|failure| failure.text)
        };
        if let Err(reason) = result {
            // Not an `Err`: that would also forget which bookmark exists already.
            state["saved"] = json!({"url": address, "id": id});
            return Ok(ui::toast("The bookmark is saved, but not its title and tags", &reason, false));
        }
    }
    *state = json!({"screen": "saved"});
    let text = format!("# Saved to Keep.md\n\n{}", ui::escape_markdown(&address));
    let actions = [
        ("Save Another", "again", Value::Null),
        ("Open Page", "open", json!(address)),
        ("Open Keep.md", "open", json!("https://keep.md")),
    ];
    Ok(shared::done(state, "Saved to Keep.md", &text, &actions))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_addresses_are_saved() {
        assert_eq!(web_address(" https://example.com/ä ").as_deref(), Some("https://example.com/%C3%A4"));
        for bad in ["", "example.com", "ftp://example.com", "javascript:alert(1)", "https://a.com two words", "секрет"] {
            assert_eq!(web_address(bad), None, "{bad}");
        }
    }

    #[test]
    fn items_keep_only_what_is_shown() {
        let item = slim(&json!({"id": 7, "title": "A\nB", "tags": [], "tagSlugs": ["x"], "contentMarkdown": "long"})).unwrap();
        assert_eq!(item, json!({"id": "7", "title": "A B", "url": "", "place": "", "tags": ["x"]}));
        assert_eq!(slim(&json!({"title": "no id"})), None);
    }

    #[test]
    fn tags_are_split_at_commas() {
        assert_eq!(split_tags(" a, два слова ,,a"), ["a", "два слова"]);
    }
}
