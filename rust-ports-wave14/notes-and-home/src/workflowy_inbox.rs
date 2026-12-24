//! Sends bullets to the Workflowy inbox and walks through shortcuts and their items.
use crate::shared::{self, Failure, ACTION, DISPOSE, RUN, SEARCH};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};
use tezbar_port_kit::web::Request;

const NAME: &str = "Workflowy";
const KEY_PAGE: &str = "https://workflowy.com/api-key/";
const API: &str = "https://workflowy.com/api";
/// What the API calls the top level.
const ROOT: &str = "None";
const MOST: usize = 200;

fn key(payload: &Value) -> Result<String, String> {
    shared::credential(payload, "apiKey", "Workflowy API key")
}

/// The inbox bullet from the settings. Only Workflowy itself gets the key and the note.
fn place(payload: &Value) -> Result<String, String> {
    let link = shared::pref(payload, "saveLocationUrl");
    if link.is_empty() {
        return Err("Add the link of your inbox bullet in the extension settings. In Workflowy, open the bullet's menu and choose Copy Internal Link.".into());
    }
    tezbar_port_kit::web::safe_link(&link)
        .filter(|link| link.starts_with("https://"))
        .ok_or_else(|| "The save location must be a link that starts with https://workflowy.com/. Check it in the extension settings.".into())
}

// ---------------------------------------------------------------- send

fn send_form(payload: &Value, state: &mut Value) -> Value {
    if let Err(text) = key(payload) {
        return shared::setup(state, NAME, &text, KEY_PAGE);
    }
    let place = match place(payload) {
        Ok(place) => place,
        Err(text) => return shared::setup(state, NAME, &text, ""),
    };
    let mut view = View::default();
    view.submit("Send and Close", "send", "close");
    view.submit("Send and Add Another", "send", "again");
    view.action("Open Workflowy Inbox", "open", place);
    view.action("Get API Key", "open", KEY_PAGE);
    view.action("Open Settings", "settings", Value::Null);
    let root = ui::node("Form", json!({}), vec![
        shared::required(shared::input("TextArea", "new_bullet_title", "Text", "", "A thought, a task or a link")),
        shared::input("TextArea", "new_bullet_note", "Note", "", "More about it"),
    ]);
    view.finish(state, "Send to Workflowy", root)
}

async fn send(ctx: &ExtensionContext, again: bool, payload: &Value, state: &mut Value) -> CoreResult {
    let (key, place) = (key(payload)?, place(payload)?);
    let title = shared::typed(payload, "new_bullet_title");
    if title.is_empty() {
        return Err("Write something first".into());
    }
    let body = json!({
        "new_bullet_id": shared::uuid()?,
        "new_bullet_title": title,
        "new_bullet_note": shared::typed(payload, "new_bullet_note"),
        "save_location_url": place,
    });
    shared::call(Request::post(format!("{API}/bullets/create/"), body).bearer(&key), NAME, &[&key]).await?;
    let mut view = View::default();
    view.action("Add Another", "again", Value::Null);
    view.action("Open Workflowy Inbox", "open", place);
    let root = shared::detail(&format!("# Sent\n\n{}", shared::preview(&title)), vec![]);
    let reply = view.finish(state, "Sent to Workflowy", root);
    if !again {
        // The bullet is saved; a window that stays open is no failure.
        let _ = ctx.host("host.window.visibility", json!({"visible": false})).await;
    }
    Ok(shared::with_toast(reply, "Sent to Workflowy"))
}

// ---------------------------------------------------------------- browse

async fn get(path: &str, key: &str) -> Result<Value, Failure> {
    shared::json(Request::get(format!("{API}/v1/{path}")).bearer(key), NAME, &[key]).await
}

/// Children in the order Workflowy shows them, with plain text.
fn slim_nodes(answer: &Value) -> Vec<Value> {
    let mut nodes: Vec<&Value> = shared::rows(answer, "nodes").iter().filter(|n| shared::plain_id(ui::text(n, "id"))).collect();
    nodes.sort_by_key(|n| n["priority"].as_i64().unwrap_or(i64::MAX));
    let text = |n: &Value, key: &str| ui::bounded(&shared::strip_html(ui::text(n, key)), 8000);
    nodes
        .iter()
        .map(|n| json!({"id": n["id"], "name": text(n, "name"), "note": text(n, "note"), "done": !n["completedAt"].is_null(), "changed": n["modifiedAt"]}))
        .collect()
}

/// Workflowy addresses a bullet by the last part of its id.
fn node_url(id: &str) -> String {
    format!("https://workflowy.com/#/{}", id.rsplit('-').next().unwrap_or(id))
}

async fn browse(payload: &Value, state: &mut Value) -> Result<Value, Failure> {
    let key = key(payload)?;
    if !state["targets"].is_array() {
        let answer = get("targets", &key).await?;
        let targets: Vec<Value> = shared::rows(&answer, "targets")
            .iter()
            .filter(|t| !ui::text(t, "key").is_empty())
            .map(|t| json!({"key": t["key"], "name": shared::line_or(&shared::strip_html(ui::text(t, "name")), 60, ui::text(t, "key"))}))
            .collect();
        state["targets"] = json!(targets);
    }
    let target = Some(ui::text(state, "target")).filter(|t| !t.is_empty()).unwrap_or(ROOT).to_owned();
    let trail = shared::rows(state, "trail").to_vec();
    let parent = trail.last().map_or(target.as_str(), |step| ui::text(step, "id")).to_owned();
    if !state["nodes"].is_array() {
        let answer = get(&format!("nodes?parent_id={}", sdk::encode_component(&parent)), &key).await?;
        state["nodes"] = json!(slim_nodes(&answer));
    }
    let query = ui::text(state, "query").to_owned();
    let nodes = shared::rows(state, "nodes").to_vec();
    let mut view = View::default();
    let mut rows = vec![];
    for node in nodes.iter().filter(|n| shared::matches(&query, &[ui::text(n, "name"), ui::text(n, "note")])).take(MOST) {
        let id = ui::text(node, "id");
        let title = shared::line_or(ui::text(node, "name"), 200, "Empty bullet");
        let ids = vec![
            view.action("Show Items Inside", "enter", json!({"id": id, "name": title})),
            view.action("Open in Workflowy", "open", node_url(id)),
            view.action("Copy Text", "copy", ui::text(node, "name")),
            view.action("Refresh", "refresh", Value::Null),
        ];
        let note = shared::line_or(ui::text(node, "note"), 160, "");
        let changed = shared::day_text(&node["changed"]);
        let state = if node["done"] == true { "Done" } else { changed.as_str() };
        rows.push(ui::list_item(id, &title, &note, Some(state), ids));
    }
    let heading = trail.last().map_or("Items", |step| ui::text(step, "name"));
    let body = if rows.is_empty() {
        let refresh = view.action("Refresh", "refresh", Value::Null);
        let (head, text) = if query.is_empty() { ("Nothing here", "This bullet has no items inside.") } else { ("Nothing found", "Try fewer or other words.") };
        ui::empty("List.EmptyView", head, text, &[refresh])
    } else {
        ui::section(heading, rows)
    };
    let mut props = json!({"searchBarPlaceholder": "Search these items", "__hasServerSearch": true, "filtering": false});
    let targets = state["targets"].clone();
    if trail.is_empty() {
        let options = targets.as_array().into_iter().flatten().map(|t| (ui::text(t, "key"), ui::text(t, "name")));
        props["searchBarAccessory"] = view.dropdown("Start at", &target, "target", std::iter::once((ROOT, "Top Level")).chain(options));
    }
    let mut root = shared::list(props, vec![body]);
    if !trail.is_empty() {
        shared::go_back(&mut view, &mut root);
    }
    Ok(view.finish(state, "Workflowy", root))
}

async fn render(command: &str, payload: &Value, state: &mut Value) -> Value {
    if command == "index" {
        return send_form(payload, state);
    }
    if let Err(text) = key(payload) {
        return shared::setup(state, NAME, &text, KEY_PAGE);
    }
    match browse(payload, state).await {
        Ok(view) => view,
        Err(failure) => {
            let inside = !shared::rows(state, "trail").is_empty();
            shared::failed(state, NAME, &failure.text, inside)
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        DISPOSE => return Ok(sdk::unchanged()),
        RUN => *state = json!({"trail": []}),
        SEARCH => state["query"] = json!(ui::bounded(ui::text(payload, "searchText"), 500)),
        ACTION => {
            let Some((verb, data)) = ui::route(state, payload) else { return Ok(render(command, payload, state).await) };
            if let Some(done) = shared::common(ctx, &verb, &data).await {
                return done;
            }
            let mut trail = shared::rows(state, "trail").to_vec();
            match verb.as_str() {
                "send" => return send(ctx, data == "again", payload, state).await,
                "enter" => trail.push(data),
                "back" => {
                    trail.pop();
                }
                "target" => state["target"] = payload["formValues"]["value"].clone(),
                "refresh" => state["targets"] = Value::Null,
                _ => {}
            }
            state["trail"] = json!(trail);
            state["nodes"] = Value::Null;
        }
        _ => {}
    }
    Ok(render(command, payload, state).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bullets_are_sorted_and_plain() {
        let nodes = slim_nodes(&json!({"nodes": [
            {"id": "b", "name": "<b>Второй</b> &amp; &#39;x&#39;", "priority": 200, "completedAt": 1700000000},
            {"id": "a", "name": "first", "note": null, "priority": 100},
            {"id": "../x", "name": "bad id"}, {"name": 5},
        ]}));
        assert_eq!(nodes.len(), 2);
        assert_eq!((&nodes[0]["name"], &nodes[0]["done"]), (&json!("first"), &json!(false)));
        assert_eq!((&nodes[1]["name"], &nodes[1]["done"]), (&json!("Второй & 'x'"), &json!(true)));
        assert!(slim_nodes(&json!([])).is_empty());
        assert_eq!(node_url("6ed4b9ca-256c-bf2e-bd70-d8754237b505"), "https://workflowy.com/#/d8754237b505");
    }
}
