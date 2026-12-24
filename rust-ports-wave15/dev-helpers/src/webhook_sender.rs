//! Webhook Sender: write a request, send it, keep presets and a history of what came back.
use crate::shared::{self, list};
use reqwest::{Method, StatusCode};
use serde_json::{json, Map, Value};
use std::time::Instant;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const STORE: &str = "webhooks";
const HISTORY: &str = "webhook_history";
const SAVED: &str = "webhook_saved";
const MOST_HISTORY: usize = 50;
const MOST_SAVED: usize = 500;
const MOST_FIELDS: usize = 50;
const MOST_BODY: usize = 1024 * 1024;
/// Characters of a response kept in the history, and drawn on screen.
const KEPT: usize = 50_000;
const METHODS: [&str; 5] = ["POST", "GET", "PUT", "PATCH", "DELETE"];
const TYPES: [(&str, &str); 4] = [("string", "Text"), ("boolean", "True or false"), ("number", "Number"), ("null", "Null")];

// ---------------------------------------------------------------- Requests

/// A request in the shape it is stored in, whatever was stored.
fn request(from: &Value) -> Value {
    let method = METHODS.iter().find(|m| **m == ui::text(from, "method")).unwrap_or(&"POST");
    let mut fields: Vec<Value> = list(&from["fields"]).iter().take(MOST_FIELDS).map(field).collect();
    if fields.is_empty() {
        fields.push(field(&Value::Null));
    }
    json!({
        "url": ui::text(from, "url"),
        "method": method,
        "bodyMode": if from["bodyMode"] == "raw" { "raw" } else { "key-value" },
        "fields": fields,
        "rawJson": ui::text(from, "rawJson"),
    })
}

fn field(from: &Value) -> Value {
    let kind = TYPES.iter().find(|(kind, _)| *kind == ui::text(from, "type")).map_or("string", |(kind, _)| kind);
    // The id becomes part of a form field's name, so a strange one is replaced.
    let id = Some(ui::text(from, "id")).filter(|id| !id.is_empty() && id.len() < 80);
    let id = id.map_or_else(shared::new_id, str::to_owned);
    json!({"id": id, "key": ui::text(from, "key"), "value": ui::text(from, "value"), "type": kind})
}

/// Takes over what is typed in the form. Parts that are not on screen keep their value.
fn merge(draft: &mut Value, values: &Value) {
    for (key, field) in [("url", "url"), ("method", "method"), ("rawJson", "raw"), ("name", "name")] {
        if let Some(typed) = values[field].as_str() {
            draft[key] = json!(typed);
        }
    }
    for field in draft["fields"].as_array_mut().into_iter().flatten() {
        let id = ui::text(field, "id").to_owned();
        for part in ["key", "value", "type"] {
            if let Some(typed) = values[format!("{part}-{id}")].as_str() {
                field[part] = json!(typed);
            }
        }
    }
}

fn typed_value(key: &str, value: &str, kind: &str) -> CoreResult {
    let trimmed = value.trim();
    match kind {
        "null" => Ok(Value::Null),
        "boolean" => match trimmed.to_ascii_lowercase().as_str() {
            "true" => Ok(json!(true)),
            "false" => Ok(json!(false)),
            _ => Err(format!("\u{201c}{}\u{201d} has to be true or false", shared::cut(key, 60))),
        },
        "number" => match serde_json::from_str::<Value>(trimmed) {
            Ok(number @ Value::Number(_)) => Ok(number),
            _ => Err(format!("\u{201c}{}\u{201d} has to be a number", shared::cut(key, 60))),
        },
        _ => Ok(json!(value)),
    }
}

/// The body to send. `GET` and `DELETE` go without one.
fn body(request: &Value) -> Result<Option<String>, String> {
    if matches!(ui::text(request, "method"), "GET" | "DELETE") {
        return Ok(None);
    }
    let text = if request["bodyMode"] == "raw" {
        let raw = ui::text(request, "rawJson").trim();
        if !raw.is_empty() {
            serde_json::from_str::<Value>(raw).map_err(|e| format!("The body is not valid JSON (line {}, column {})", e.line(), e.column()))?;
        }
        raw.to_owned()
    } else {
        let mut object = Map::new();
        for field in list(&request["fields"]) {
            let key = ui::text(field, "key").trim();
            if !key.is_empty() {
                object.insert(key.into(), typed_value(key, ui::text(field, "value"), ui::text(field, "type"))?);
            }
        }
        if object.is_empty() { String::new() } else { Value::Object(object).to_string() }
    };
    if text.len() > MOST_BODY {
        return Err("The body is too large to send".into());
    }
    Ok((!text.is_empty()).then_some(text))
}

fn target(request: &Value) -> Result<Url, String> {
    let typed = ui::text(request, "url").trim();
    if typed.is_empty() {
        return Err("Type the URL to send to".into());
    }
    let url = Url::parse(typed).map_err(|_| "This is not a valid URL")?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("The URL has to start with http:// or https://".into());
    }
    web::safe_link(url.as_str()).ok_or("The URL cannot contain a user name or password")?;
    Ok(url)
}

fn pretty(text: &str) -> String {
    match serde_json::from_str::<Value>(text) {
        Ok(value) => serde_json::to_string_pretty(&value).unwrap_or_else(|_| text.to_owned()),
        Err(_) => text.to_owned(),
    }
}

fn status_text(status: u64) -> String {
    let reason = u16::try_from(status).ok().and_then(|s| StatusCode::from_u16(s).ok()).and_then(|s| s.canonical_reason());
    match reason {
        Some(reason) => format!("{status} {reason}"),
        None => status.to_string(),
    }
}

fn mark(status: u64) -> &'static str {
    match status {
        200..=299 => "\u{1f7e2}",
        300..=399 => "\u{1f7e1}",
        400.. => "\u{1f534}",
        _ => "\u{26aa}",
    }
}

fn ago(timestamp: u64) -> String {
    let minutes = shared::now_ms().saturating_sub(timestamp) / 60_000;
    match minutes {
        0 => "just now".into(),
        1..=59 => format!("{minutes} min ago"),
        60..=1439 => format!("{} h ago", minutes / 60),
        _ => format!("{} d ago", minutes / 1440),
    }
}

fn milliseconds(ms: u64) -> String {
    if ms < 1000 { format!("{ms} ms") } else { format!("{:.1} s", ms as f64 / 1000.0) }
}

// ---------------------------------------------------------------- Storage

async fn stored(ctx: &ExtensionContext) -> Result<Value, String> {
    sdk::read_store(ctx, STORE).await.map_err(|_| "The saved webhooks could not be read".into())
}

fn find<'a>(items: &'a Value, id: &Value) -> Option<&'a Value> {
    list(items).iter().find(|item| item["id"] == *id)
}

fn entries<'a>(store: &'a mut Value, key: &str) -> Result<&'a mut Vec<Value>, String> {
    if !store[key].is_array() {
        store[key] = json!([]);
    }
    store[key].as_array_mut().ok_or_else(|| "The saved webhooks could not be read".into())
}

async fn remember(ctx: &ExtensionContext, entry: Value) -> Result<(), String> {
    sdk::update_store(ctx, STORE, move |store| {
        let history = entries(store, HISTORY)?;
        history.insert(0, entry);
        history.truncate(MOST_HISTORY);
        Ok(())
    })
    .await
    .map(drop)
}

async fn save(ctx: &ExtensionContext, draft: &mut Value) -> Result<(), String> {
    let name = ui::clean_line(ui::text(draft, "name"), 200);
    if name.is_empty() {
        return Err("Type a name to save this webhook under".into());
    }
    target(draft)?;
    body(draft)?;
    let id = draft["savedId"].as_str().map_or_else(shared::new_id, str::to_owned);
    let mut entry = json!({"id": id, "name": name, "createdAt": shared::now_ms(), "request": request(draft)});
    sdk::update_store(ctx, STORE, move |store| {
        let saved = entries(store, SAVED)?;
        match saved.iter().position(|old| old["id"] == entry["id"]) {
            Some(at) => {
                entry["createdAt"] = saved[at]["createdAt"].clone();
                saved[at] = entry;
            }
            None if saved.len() >= MOST_SAVED => return Err(format!("You can save up to {MOST_SAVED} webhooks")),
            None => saved.insert(0, entry),
        }
        Ok(())
    })
    .await?;
    draft["savedId"] = json!(id);
    Ok(())
}

// ---------------------------------------------------------------- Screens

async fn home(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let store = stored(ctx).await?;
    let mut view = ui::View::default();
    let new = view.action("New Webhook", "new", Value::Null);
    let mut first = ui::list_item("new", "Send New Webhook", "Write a request and send it", None, vec![new.clone()]);
    first["props"]["icon"] = json!("Plus");
    let mut sections = vec![ui::section("Actions", vec![first])];

    let saved = list(&store[SAVED]).iter().map(|item| {
        let id = item["id"].clone();
        let actions = vec![
            view.action("Send Webhook", "send-saved", id.clone()),
            view.action("Open in Form", "edit-saved", id.clone()),
            view.action("Delete Saved Webhook", "delete-saved", id.clone()),
            new.clone(),
        ];
        let request = &item["request"];
        let address = shared::cut(&ui::clean_line(ui::text(request, "url"), 400), 60);
        let method = Some(ui::text(request, "method"));
        ui::list_item(&format!("saved-{}", ui::text(item, "id")), ui::text(item, "name"), &address, method, actions)
    });
    let saved: Vec<Value> = saved.collect();
    if !saved.is_empty() {
        sections.push(ui::section("Saved Webhooks", saved));
    }

    let history = list(&store[HISTORY]).iter().map(|item| {
        let id = item["id"].clone();
        let request = &item["request"];
        let status = item["responseStatus"].as_u64();
        let mut actions = vec![];
        if status.is_some() {
            actions.push(view.action("View Response", "response", id.clone()));
            actions.push(view.action("Edit in Form", "edit-history", id.clone()));
        } else {
            actions.push(view.action("Open in Form (Failed)", "edit-history", id.clone()));
        }
        actions.push(view.action("Delete Entry", "delete-entry", id.clone()));
        actions.push(view.action("Clear All History", "clear", Value::Null));
        actions.push(new.clone());
        let title = shared::cut(&ui::clean_line(ui::text(request, "url"), 400), 60);
        let outcome = status.map_or_else(|| ui::clean_line(ui::text(item, "error"), 200), status_text);
        let subtitle = format!("{} \u{b7} {outcome}", ui::text(request, "method"));
        let time = ago(item["timestamp"].as_u64().unwrap_or_default());
        let mut row = ui::list_item(&format!("history-{}", ui::text(item, "id")), &title, &subtitle, Some(&time), actions);
        row["props"]["icon"] = json!(status.map_or("\u{26a0}\u{fe0f}", mark));
        row
    });
    let history: Vec<Value> = history.collect();
    if !history.is_empty() {
        sections.push(ui::section("Recent History", history));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search saved webhooks and history", "actionIds": [new]}), sections);
    state["screen"] = json!("home");
    Ok(shared::finish(view, state, "Send Webhook", root))
}

fn choice(id: &str, title: &str, chosen: &str, options: impl Iterator<Item = (&'static str, &'static str)>) -> Value {
    let options = options.map(|(value, title)| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![]));
    ui::node("Form.Dropdown", json!({"id": id, "title": title, "defaultValue": chosen}), options.collect())
}

fn text_field(id: &str, title: &str, value: &str, placeholder: &str) -> Value {
    ui::node("Form.TextField", json!({"id": id, "title": title, "defaultValue": value, "placeholder": placeholder}), vec![])
}

fn form(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let draft = state["draft"].clone();
    let raw = draft["bodyMode"] == "raw";
    let fields = list(&draft["fields"]);
    let mut actions = vec![view.submit("Send Webhook", "send", Value::Null), view.submit("Save Webhook", "save", Value::Null)];
    if raw {
        actions.push(view.submit("Use Key-Value Fields", "mode", "key-value"));
    } else {
        actions.push(view.submit("Add Field", "add", Value::Null));
        if fields.len() > 1 {
            for (index, field) in fields.iter().enumerate() {
                actions.push(view.submit(&format!("Remove Field {}", index + 1), "remove", field["id"].clone()));
            }
        }
        actions.push(view.submit("Use Raw JSON", "mode", "raw"));
    }
    let mut parts = vec![
        text_field("url", "URL", ui::text(&draft, "url"), "https://example.com/hooks/123"),
        choice("method", "Method", ui::text(&draft, "method"), METHODS.iter().map(|m| (*m, *m))),
        ui::node("Form.Description", json!({"title": "Body", "text": "Sent as JSON. GET and DELETE are sent without a body."}), vec![]),
    ];
    if raw {
        parts.push(ui::node(
            "Form.TextArea",
            json!({"id": "raw", "title": "Raw JSON", "defaultValue": ui::text(&draft, "rawJson"), "placeholder": "{\"key\": \"value\"}"}),
            vec![],
        ));
    } else {
        for (index, field) in fields.iter().enumerate() {
            let (id, number) = (ui::text(field, "id"), index + 1);
            parts.push(ui::node("Form.Separator", json!({}), vec![]));
            parts.push(text_field(&format!("key-{id}"), &format!("Key {number}"), ui::text(field, "key"), "name"));
            parts.push(text_field(&format!("value-{id}"), &format!("Value {number}"), ui::text(field, "value"), "value"));
            parts.push(choice(&format!("type-{id}"), &format!("Type {number}"), ui::text(field, "type"), TYPES.iter().copied()));
        }
    }
    parts.push(ui::node("Form.Separator", json!({}), vec![]));
    parts.push(text_field("name", "Name", ui::text(&draft, "name"), "Only needed to save it"));
    let back = view.callback("home", Value::Null);
    let root = ui::node("Form", json!({"actionIds": actions, "backActionId": back}), parts);
    state["screen"] = json!("form");
    shared::finish(view, state, "Webhook", root)
}

fn response(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let answer = state["answer"].clone();
    let request = &answer["request"];
    let status = answer["responseStatus"].as_u64().unwrap_or_default();
    let text = ui::text(&answer, "responseBody");
    let mut markdown = format!("# {} {}\n\n## Response\n\n", mark(status), status_text(status));
    if text.is_empty() {
        markdown.push_str("The answer has no body.");
    } else {
        let language = if serde_json::from_str::<Value>(text).is_ok() { "json" } else { "" };
        markdown.push_str(&shared::fenced(language, &shared::cut(text, KEPT)));
    }
    let sent = body(request).ok().flatten().map(|sent| pretty(&sent));
    if let Some(sent) = &sent {
        markdown.push_str(&format!("\n\n## Request body\n\n{}", shared::fenced("json", &shared::cut(sent, KEPT))));
    }
    let url = ui::text(request, "url");
    let mut actions = vec![view.action("Edit in Form", "edit-answer", Value::Null)];
    if !text.is_empty() {
        actions.push(view.action("Copy Response", "copy-response", Value::Null));
    }
    if let Some(sent) = sent {
        actions.push(view.action("Copy Request Body", "copy", sent));
    }
    actions.push(view.action("Copy URL", "copy", url));
    let back = view.callback("home", Value::Null);
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions, "backActionId": back}), vec![]);
    root["metadata"] = shared::metadata(vec![
        shared::label("Status", &status_text(status)),
        shared::label("Time", &milliseconds(answer["responseTime"].as_u64().unwrap_or_default())),
        shared::label("Method", ui::text(request, "method")),
        shared::label("URL", &shared::cut(url, 200)),
    ]);
    state["screen"] = json!("response");
    shared::finish(view, state, "Response", root)
}

async fn show(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    match ui::text(state, "screen") {
        "form" => Ok(form(state)),
        "response" => Ok(response(state)),
        _ => home(ctx, state).await,
    }
}

/// Checks the request, asks, sends it once and writes down what happened.
async fn send(ctx: &ExtensionContext, state: &mut Value, draft: Value) -> CoreResult {
    let request = request(&draft);
    let (url, body) = (target(&request)?, body(&request)?);
    let method = ui::text(&request, "method").to_owned();
    let host = url.host_str().unwrap_or_default();
    let detail = match &body {
        Some(body) => format!("{method} to {host} with a JSON body of {} bytes", body.len()),
        None => format!("{method} to {host} without a body"),
    };
    if !shared::confirm(ctx, "Send this webhook?", &detail, "Send").await? {
        state["draft"] = draft;
        return show(ctx, state).await;
    }
    let mut call = web::Request::new(Method::from_bytes(method.as_bytes()).map_err(|_| "Unknown method")?, url.as_str())
        .allow_http()
        .follow()
        .timeout(30)
        .limit(8 * 1024 * 1024);
    if let Some(body) = body {
        call = call.body(web::Body::Bytes(body.into_bytes(), "application/json".into()));
    }
    let begun = Instant::now();
    let result = call.send().await;
    let mut entry = json!({"id": shared::new_id(), "timestamp": shared::now_ms(), "request": request});
    let (reply, notice) = match result {
        Ok(reply) => {
            let text = pretty(&reply.text());
            entry["responseStatus"] = json!(reply.status);
            entry["responseTime"] = json!(begun.elapsed().as_millis() as u64);
            entry["responseBody"] = json!(shared::cut(&text, KEPT));
            state["answer"] = entry.clone();
            state["answer"]["responseBody"] = json!(text);
            state["draft"] = draft;
            (response(state), None)
        }
        Err(reason) => {
            entry["error"] = json!(reason);
            state["draft"] = draft;
            (form(state), Some(format!("The request failed. {reason}")))
        }
    };
    // The request is out already, so a full disk must not look like a failed request.
    let kept = remember(ctx, entry).await;
    Ok(match (notice, kept) {
        (Some(notice), _) => shared::with_toast(reply, &notice, false),
        (None, Err(_)) => shared::with_toast(reply, "Sent, but the history could not be saved", false),
        (None, Ok(())) => reply,
    })
}

/// Asks, then removes entries from the store.
async fn remove(ctx: &ExtensionContext, state: &mut Value, verb: &str, id: Value) -> CoreResult {
    let (key, question, detail, button) = match verb {
        "delete-saved" => (SAVED, "Delete this saved webhook?", "It cannot be brought back.", "Delete"),
        "delete-entry" => (HISTORY, "Delete this history entry?", "It cannot be brought back.", "Delete"),
        _ => (HISTORY, "Clear the whole history?", "Saved webhooks stay.", "Clear"),
    };
    if !shared::confirm(ctx, question, detail, button).await? {
        return Ok(sdk::unchanged());
    }
    let all = verb == "clear";
    sdk::update_store(ctx, STORE, move |store| {
        entries(store, key)?.retain(|item| !all && item["id"] != id);
        Ok(())
    })
    .await?;
    Ok(shared::with_toast(home(ctx, state).await?, if all { "History cleared" } else { "Deleted" }, true))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == shared::RUN {
        *state = json!({});
        return home(ctx, state).await;
    }
    if op != shared::ACTION {
        return Ok(sdk::unchanged());
    }
    let Some((verb, data)) = ui::route(state, payload) else { return show(ctx, state).await };
    let mut draft = state["draft"].clone();
    if state["screen"] == "form" {
        merge(&mut draft, &payload["formValues"]);
    }
    let gone = || "This entry no longer exists".to_owned();
    match verb.as_str() {
        "home" => return home(ctx, state).await,
        "copy" => return ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied").await,
        "copy-response" => return ui::copy_text(ctx, ui::text(&state["answer"], "responseBody"), "Copied the response").await,
        "delete-saved" | "delete-entry" | "clear" => return remove(ctx, state, &verb, data).await,
        "send" => return send(ctx, state, draft).await,
        "save" => {
            save(ctx, &mut draft).await?;
            state["draft"] = draft;
            return Ok(shared::with_toast(form(state), "Webhook saved", true));
        }
        "new" => state["draft"] = request(&Value::Null),
        "send-saved" | "edit-saved" => {
            let store = stored(ctx).await?;
            let item = find(&store[SAVED], &data).ok_or_else(gone)?;
            draft = request(&item["request"]);
            draft["name"] = item["name"].clone();
            draft["savedId"] = item["id"].clone();
            if verb == "send-saved" {
                return send(ctx, state, draft).await;
            }
            state["draft"] = draft;
        }
        "response" | "edit-history" => {
            let store = stored(ctx).await?;
            let item = find(&store[HISTORY], &data).ok_or_else(gone)?;
            if verb == "response" {
                state["answer"] = item.clone();
                return Ok(response(state));
            }
            state["draft"] = request(&item["request"]);
        }
        "edit-answer" => state["draft"] = request(&state["answer"]["request"]),
        "add" => {
            let fields = draft["fields"].as_array_mut().ok_or_else(gone)?;
            if fields.len() >= MOST_FIELDS {
                return Err(format!("A webhook can have up to {MOST_FIELDS} fields. Use raw JSON for more."));
            }
            fields.push(field(&Value::Null));
            state["draft"] = draft;
        }
        "remove" => {
            let fields = draft["fields"].as_array_mut().ok_or_else(gone)?;
            fields.retain(|field| field["id"] != data);
            state["draft"] = draft;
        }
        "mode" => {
            draft["bodyMode"] = data;
            state["draft"] = draft;
        }
        _ => {}
    }
    Ok(form(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(fields: Value) -> Value {
        json!({"method": "POST", "bodyMode": "key-value", "fields": fields})
    }

    #[test]
    fn fields_become_typed_json() {
        let request = with(json!([
            {"key": " имя ", "value": "Ада 🙂", "type": "string"}, {"key": "n", "value": " 4.50 ", "type": "number"},
            {"key": "ok", "value": "TRUE", "type": "boolean"}, {"key": "none", "value": "x", "type": "null"}, {"key": " ", "value": "x"}
        ]));
        assert_eq!(body(&request).unwrap().unwrap(), r#"{"имя":"Ада 🙂","n":4.5,"ok":true,"none":null}"#);
        for (kind, value) in [("number", "abc"), ("number", ""), ("number", "NaN"), ("boolean", "yes")] {
            assert!(body(&with(json!([{"key": "a", "value": value, "type": kind}]))).is_err(), "{kind} {value}");
        }
        assert_eq!(body(&with(json!([]))).unwrap(), None);
    }

    #[test]
    fn raw_bodies_are_checked_and_sent_as_typed() {
        let raw = |method: &str, text: &str| body(&json!({"method": method, "bodyMode": "raw", "rawJson": text}));
        assert_eq!(raw("PUT", " {\"b\": 1.0} ").unwrap().unwrap(), "{\"b\": 1.0}");
        assert_eq!(raw("PUT", "").unwrap(), None);
        assert!(raw("PATCH", "{a}").is_err());
        assert_eq!(raw("GET", "{a}").unwrap(), None);
    }

    #[test]
    fn addresses_are_checked() {
        let url = |text: &str| target(&json!({"url": text}));
        assert!(url("http://localhost:3000/hook").is_ok());
        for bad in ["", "example.com", "ftp://a.com", "https://u:p@a.com", "http://"] {
            assert!(url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn stored_requests_are_repaired() {
        let fixed = request(&json!({"method": "BREW", "fields": "x"}));
        assert_eq!((&fixed["method"], list(&fixed["fields"]).len()), (&json!("POST"), 1));
        let mut draft = request(&json!({"fields": [{"id": "a", "key": "k"}]}));
        merge(&mut draft, &json!({"url": "u", "value-a": "v", "type-a": "number"}));
        assert_eq!(draft["fields"][0], json!({"id": "a", "key": "k", "value": "v", "type": "number"}));
    }

    #[test]
    fn times_are_short() {
        assert_eq!(ago(shared::now_ms()), "just now");
        assert_eq!(ago(shared::now_ms() - 3 * 3_600_000), "3 h ago");
        assert_eq!(milliseconds(1250), "1.2 s");
    }
}
