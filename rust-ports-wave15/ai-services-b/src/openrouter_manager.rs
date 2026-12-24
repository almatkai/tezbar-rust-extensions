//! OpenRouter Manager: credits, and the API keys of an account.
use crate::kit::{self, Panel};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web::{Body, Request},
};

const API: &str = "https://openrouter.ai/api/v1";
const DETAIL: &str = "List.Item.Detail";
/// OpenRouter sends up to 100 keys at a time.
const PAGE: usize = 100;
const MAX_KEYS: usize = 500;

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = match op {
        "extension:run-command" => {
            *state = json!({});
            ("start".to_owned(), Value::Null)
        }
        "extension:invoke-action" => ui::route(state, payload).unwrap_or_default(),
        _ => return Ok(sdk::unchanged()),
    };
    let text = data.as_str().unwrap_or_default();
    match verb.as_str() {
        "settings" => return kit::settings(ctx).await,
        "open" => return ui::open_url(ctx, text).await,
        "copy" => return ui::copy_text(ctx, text, "Copied").await,
        _ => {}
    }
    let hint = "Create a management key on openrouter.ai under Settings, Management Keys. An ordinary API key cannot manage keys.";
    if let Some(screen) = kit::missing(payload, state, "OpenRouter", &[("management_key", "management key")], hint) {
        return Ok(screen);
    }
    if command == "show-credits" {
        return Ok(credits(payload, state).await);
    }
    // "Try Again" after a missing key starts the command as well.
    if verb == "start" || state["screen"].is_null() {
        match command {
            "create-api-key" => return Ok(new_form(state)),
            "update-api-key" => {
                let hash = ui::text(&payload["argumentValues"], "hash").trim().to_owned();
                return Ok(edit(payload, state, &hash).await);
            }
            _ => {}
        }
    }
    keys(ctx, &verb, text, payload, state).await
}

async fn call(payload: &Value, method: Method, path: &str, body: Option<Value>) -> CoreResult {
    let key = kit::preference(payload, "management_key");
    let mut request = Request::new(method, format!("{API}/{path}")).bearer(&key);
    if let Some(body) = body {
        request = request.body(Body::Json(body));
    }
    kit::call(request, &[&key]).await
}

// ---- Credits

async fn credits(payload: &Value, state: &mut Value) -> Value {
    let reply = call(payload, Method::GET, "credits", None).await;
    let numbers = reply.and_then(|r| {
        let part = |name: &str| kit::number(&r["data"][name]);
        part("total_credits").zip(part("total_usage")).ok_or_else(|| "OpenRouter sent an answer Tezbar could not read".to_owned())
    });
    let (total, used) = match numbers {
        Ok(numbers) => numbers,
        Err(reason) => return kit::trouble(state, "Show Credits", "Could not load your credits", &reason, false),
    };
    let mut view = View::default();
    let common = vec![view.act("Refresh", "refresh", Value::Null), view.act("Open Credits Page", "open", "https://openrouter.ai/settings/credits")];
    let rows = [("left", "Credits Left", total - used), ("total", "Total Credits", total), ("usage", "Total Usage", used)]
        .into_iter()
        .map(|(id, title, amount)| {
            let amount = kit::money(amount);
            let mut actions = common.clone();
            actions.push(view.act("Copy Amount", "copy", amount.as_str()));
            ui::list_item(id, title, "", Some(&amount), actions)
        })
        .collect();
    let root = ui::node("List", json!({"searchBarPlaceholder": "Filter", "actionIds": common}), rows);
    kit::show(view, state, "Show Credits", root)
}

// ---- Keys

async fn keys(ctx: &ExtensionContext, verb: &str, hash: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match verb {
        "new" => return Ok(new_form(state)),
        "create" => return create(ctx, payload, state).await,
        "copy-new" => {
            // The key lives only in the memory of this session, never in a view or a file.
            let secret = ui::text(&state["created"], "key").to_owned();
            if secret.is_empty() {
                return Err("The key is no longer available".into());
            }
            return ui::copy_text(ctx, &secret, "API key copied").await;
        }
        "edit" => return Ok(edit(payload, state, hash).await),
        "save" => return save(payload, state, hash).await,
        "enable" | "disable" | "delete" => return change(ctx, verb, hash, payload, state).await,
        // "Refresh" on a key that could not be opened tries that key again.
        "refresh" if state["screen"] == "edit" => {
            let hash = ui::text(state, "hash").to_owned();
            return Ok(edit(payload, state, &hash).await);
        }
        "" if state["screen"] == "created" => return Ok(created_view(state)),
        "" if state["screen"] == "form" => return Ok(new_form(state)),
        "" if state["screen"] == "edit" => return Ok(sdk::unchanged()),
        _ => {}
    }
    Ok(keys_screen(payload, state).await)
}

async fn all_keys(payload: &Value) -> Result<Vec<Value>, String> {
    let mut all: Vec<Value> = vec![];
    while all.len() < MAX_KEYS {
        let reply = call(payload, Method::GET, &format!("keys?include_disabled=true&offset={}", all.len()), None).await?;
        let page = reply["data"].as_array().ok_or("OpenRouter sent an answer Tezbar could not read")?;
        let before = all.len();
        for key in page.iter().filter(|k| !ui::text(k, "hash").is_empty()) {
            if !all.iter().any(|k| k["hash"] == key["hash"]) {
                all.push(key.clone());
            }
        }
        if page.len() < PAGE || all.len() == before {
            break;
        }
    }
    all.truncate(MAX_KEYS);
    Ok(all)
}

async fn keys_screen(payload: &Value, state: &mut Value) -> Value {
    state["screen"] = json!("list");
    state["created"] = Value::Null;
    match all_keys(payload).await {
        Ok(found) => {
            state["keys"] = json!(found);
            keys_view(state)
        }
        Err(reason) => kit::trouble(state, "Show API Keys", "Could not load your API keys", &reason, false),
    }
}

fn amount(value: &Value) -> String {
    kit::number(value).map(kit::money).unwrap_or_else(|| "None".into())
}

fn yes(value: &Value) -> &'static str {
    if value == true { "Yes" } else { "No" }
}

fn key_facts(key: &Value) -> Vec<Value> {
    let label = |title: &str, text: &str| kit::label(DETAIL, title, text);
    let time = |name: &str| kit::local_time(&key[name]).unwrap_or_else(|| "Never".into());
    let reset = match ui::text(key, "limit_reset") {
        "" => "Never",
        reset => reset,
    };
    let mut rows = vec![
        label("Hash", ui::text(key, "hash")),
        label("Created", &time("created_at")),
        label("Updated", &time("updated_at")),
        label("Expires", &time("expires_at")),
        kit::separator(DETAIL),
        label("Limit", &amount(&key["limit"])),
        label("Limit left", &amount(&key["limit_remaining"])),
        label("Limit resets", &ui::clean_line(reset, 60)),
        label("Limit includes BYOK", yes(&key["include_byok_in_limit"])),
    ];
    for (name, prefix) in [("Usage", "usage"), ("BYOK usage", "byok_usage")] {
        rows.push(kit::separator(DETAIL));
        for (when, suffix) in [("", ""), (" today", "_daily"), (" this week", "_weekly"), (" this month", "_monthly")] {
            rows.push(label(&format!("{name}{when}"), &kit::money(kit::number(&key[format!("{prefix}{suffix}")]).unwrap_or(0.0))));
        }
    }
    rows
}

fn keys_view(state: &mut Value) -> Value {
    let mut view = View::default();
    let keys = state["keys"].clone();
    let mut groups = [vec![], vec![]];
    for key in kit::list(&keys) {
        let (hash, disabled) = (ui::text(key, "hash"), key["disabled"] == true);
        let name = ui::clean_line(ui::text(key, "name"), 200);
        let actions = vec![
            view.act("Copy Hash", "copy", hash),
            view.act("Edit Key", "edit", hash),
            view.act("Create New Key", "new", Value::Null),
            if disabled { view.act("Enable Key", "enable", hash) } else { view.act("Disable Key", "disable", hash) },
            view.act("Delete Key", "delete", hash),
            view.act("Refresh", "refresh", Value::Null),
        ];
        let mut row = ui::list_item(hash, if name.is_empty() { "Unnamed Key" } else { &name }, "", None, actions);
        kit::panel(&mut row, "", key_facts(key));
        groups[usize::from(disabled)].push(row);
    }
    let any = !kit::list(&keys).is_empty();
    let common = vec![view.act("Create New Key", "new", Value::Null), view.act("Refresh", "refresh", Value::Null)];
    let [enabled, disabled] = groups;
    let mut children: Vec<Value> = [("Enabled", enabled), ("Disabled", disabled)]
        .into_iter()
        .filter(|(_, rows)| !rows.is_empty())
        .map(|(title, rows)| ui::section(title, rows))
        .collect();
    if !any {
        children.push(ui::empty("List.EmptyView", "No API keys yet", "Create the first key of this account.", &common));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search your keys", "isShowingDetail": any, "actionIds": common}), children);
    kit::show(view, state, "Show API Keys", root)
}

async fn change(ctx: &ExtensionContext, verb: &str, hash: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let Some(key) = kit::list(&state["keys"]).iter().find(|k| k["hash"] == hash).cloned() else {
        return Ok(keys_screen(payload, state).await);
    };
    let path = format!("keys/{}", kit::segment(hash)?);
    let name = kit::clip(&ui::clean_line(ui::text(&key, "name"), 200), 100);
    let disable = verb == "disable";
    let asked = match verb {
        "delete" => Some(("Delete this API key?", format!("\"{name}\" stops working at once and cannot be restored."), "Delete Key")),
        _ if disable => Some(("Disable this API key?", format!("Apps that use \"{name}\" stop working until you enable it again."), "Disable Key")),
        _ => None,
    };
    if let Some((title, body, button)) = asked {
        if !kit::confirm(ctx, title, &body, button).await? {
            return Ok(sdk::unchanged());
        }
    }
    let (sent, done) = match verb {
        "delete" => (call(payload, Method::DELETE, &path, None).await, "API key deleted"),
        _ => (
            call(payload, Method::PATCH, &path, Some(json!({"disabled": disable}))).await,
            if disable { "API key disabled" } else { "API key enabled" },
        ),
    };
    sent?;
    Ok(kit::with_notice(keys_screen(payload, state).await, done, true))
}

// ---- Forms

/// Each form has its own field ids: the app keeps typed text by id.
fn field_id(state: &Value, name: &str) -> String {
    format!("{name}-{}", kit::size(&state["form"], 0))
}

fn next_form(state: &mut Value) {
    state["form"] = json!(kit::size(&state["form"], 0) + 1);
}

/// The fields that creating and editing have in common, filled from `key`.
fn fields(state: &Value, key: &Value) -> Vec<Value> {
    let limit = kit::number(&key["limit"]).map(|n| n.to_string()).unwrap_or_default();
    let options = [("", "Never"), ("daily", "Daily"), ("weekly", "Weekly"), ("monthly", "Monthly")]
        .iter()
        .map(|(value, title)| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![]))
        .collect();
    let id = |name: &str| field_id(state, name);
    vec![
        ui::node("Form.TextField", json!({"id": id("name"), "title": "Name", "placeholder": "My API key", "defaultValue": ui::text(key, "name")}), vec![]),
        ui::node("Form.TextField", json!({"id": id("limit"), "title": "Limit in USD", "placeholder": "No limit", "defaultValue": limit}), vec![]),
        ui::node("Form.Dropdown", json!({"id": id("limit_reset"), "title": "Limit Resets", "defaultValue": ui::text(key, "limit_reset")}), options),
        ui::node(
            "Form.Checkbox",
            json!({"id": id("include_byok_in_limit"), "title": "BYOK", "label": "Count usage with your own provider keys", "defaultValue": key["include_byok_in_limit"] == true}),
            vec![],
        ),
    ]
}

/// The values of `fields`, checked. An empty limit is `null`.
fn entered(payload: &Value, state: &Value) -> CoreResult {
    let text = |name: &str| kit::field(payload, &field_id(state, name)).trim().to_owned();
    let name = ui::clean_line(&text("name"), 200);
    if name.is_empty() {
        return Err("Enter a name for the key".into());
    }
    let limit = match text("limit").as_str() {
        "" => Value::Null,
        raw => match raw.trim_start_matches('$').parse::<f64>() {
            Ok(limit) if limit.is_finite() && limit > 0.0 => json!(limit),
            _ => return Err("The limit must be a number above zero".into()),
        },
    };
    let reset = match text("limit_reset").as_str() {
        reset @ ("daily" | "weekly" | "monthly") => json!(reset),
        _ => Value::Null,
    };
    let byok = payload["formValues"][field_id(state, "include_byok_in_limit")] == true;
    Ok(json!({"name": name, "limit": limit, "limit_reset": reset, "include_byok_in_limit": byok}))
}

/// The end of a day in local time, or an exact time, as OpenRouter expects it.
fn expiry(raw: &str, now: chrono::DateTime<chrono::Local>) -> Result<Option<String>, String> {
    use chrono::{DateTime, NaiveDate, NaiveDateTime, SecondsFormat, TimeZone};
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    let local = |time: NaiveDateTime| chrono::Local.from_local_datetime(&time).earliest();
    let time = DateTime::parse_from_rfc3339(raw)
        .map(|t| t.with_timezone(&chrono::Local))
        .ok()
        .or_else(|| ["%Y-%m-%d %H:%M", "%Y-%m-%dT%H:%M"].iter().find_map(|f| NaiveDateTime::parse_from_str(raw, f).ok()).and_then(local))
        .or_else(|| NaiveDate::parse_from_str(raw, "%Y-%m-%d").ok().and_then(|day| day.and_hms_opt(23, 59, 59)).and_then(local))
        .ok_or("Write the expiration as 2027-12-31 or 2027-12-31 18:00")?;
    if time <= now {
        return Err("The expiration must be in the future".into());
    }
    Ok(Some(time.to_utc().to_rfc3339_opts(SecondsFormat::Secs, true)))
}

fn new_form(state: &mut Value) -> Value {
    if state["screen"] != "form" {
        next_form(state);
    }
    // Opened from the list, the form leads back to it.
    let back = state["keys"].is_array();
    state["screen"] = json!("form");
    state["created"] = Value::Null;
    let mut view = View::default();
    let submit = view.send("Create API Key", "create", Value::Null);
    let mut all = fields(state, &Value::Null);
    all.push(ui::node("Form.DatePicker", json!({"id": field_id(state, "expires_at"), "title": "Expires", "placeholder": "2027-12-31 (optional)"}), vec![]));
    let mut props = json!({"navigationTitle": "Create API Key", "actionIds": [submit]});
    if back {
        props["backActionId"] = json!(view.hook("list", Value::Null));
    }
    kit::show(view, state, "Create API Key", ui::node("Form", props, all))
}

async fn create(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let mut body = entered(payload, state)?;
    if let Some(time) = expiry(kit::field(payload, &field_id(state, "expires_at")), chrono::Local::now())? {
        body["expires_at"] = json!(time);
    }
    if let Some(body) = body.as_object_mut() {
        body.retain(|_, value| !value.is_null() && *value != false);
    }
    let name = ui::text(&body, "name").to_owned();
    let reply = call(payload, Method::POST, "keys", Some(body)).await.map_err(|reason| format!("Key not created. {reason}"))?;
    let secret = ui::text(&reply, "key").to_owned();
    state["screen"] = json!("created");
    state["created"] = json!({"name": name, "key": secret});
    // The key exists now, so a clipboard problem must not hide it behind an error.
    let copied = !secret.is_empty() && ui::copy_text(ctx, &secret, "").await.is_ok();
    state["created"]["copied"] = json!(copied);
    let said = if copied { "API key created and copied" } else { "API key created, but not copied" };
    Ok(kit::with_notice(created_view(state), said, copied))
}

fn created_view(state: &mut Value) -> Value {
    let created = state["created"].clone();
    let mut view = View::default();
    let mut actions = vec![];
    let text = if ui::text(&created, "key").is_empty() {
        "OpenRouter created the key but did not send it. Delete it and create another one."
    } else {
        actions.push(view.act("Copy API Key", "copy-new", Value::Null));
        match created["copied"] == true {
            true => "The key is in your clipboard. OpenRouter shows it only once, so save it before you close this window.",
            false => "Copying failed. Copy the key now: OpenRouter shows it only once.",
        }
    };
    actions.push(view.act("Create New Key", "new", Value::Null));
    actions.push(view.act("Show API Keys", "list", Value::Null));
    let markdown = format!("# {}\n\n{text}", ui::escape_markdown(ui::text(&created, "name")));
    let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    kit::show(view, state, "API Key Created", root)
}

async fn edit(payload: &Value, state: &mut Value, hash: &str) -> Value {
    state["screen"] = json!("edit");
    state["hash"] = json!(hash);
    let back = state["keys"].is_array();
    let path = match kit::segment(hash) {
        Ok(hash) => format!("keys/{hash}"),
        Err(_) => return unknown_key(state, "A key hash has only letters and digits. Copy it from \"Show API Keys\"."),
    };
    match call(payload, Method::GET, &path, None).await {
        Ok(reply) if reply["data"].is_object() => {
            next_form(state);
            edit_form(state, &reply["data"], hash, back)
        }
        Ok(_) => kit::trouble(state, "Update API Key", "Could not open this key", "OpenRouter sent an answer Tezbar could not read", back),
        Err(reason) if reason.contains("could not find") => unknown_key(state, "OpenRouter has no API key with this hash."),
        Err(reason) => kit::trouble(state, "Update API Key", "Could not open this key", &reason, back),
    }
}

fn unknown_key(state: &mut Value, reason: &str) -> Value {
    let mut view = View::default();
    let actions = vec![view.act("Show API Keys", "list", Value::Null), view.act("Try Again", "refresh", Value::Null)];
    kit::message(view, state, "No such API key", reason, actions)
}

fn edit_form(state: &mut Value, key: &Value, hash: &str, back: bool) -> Value {
    let mut view = View::default();
    let actions = vec![view.send("Save Changes", "save", hash), view.act("Show API Keys", "list", Value::Null)];
    let mut all = fields(state, key);
    all.push(ui::node(
        "Form.Checkbox",
        json!({"id": field_id(state, "disabled"), "title": "Status", "label": "Disabled", "defaultValue": key["disabled"] == true}),
        vec![],
    ));
    let mut props = json!({"navigationTitle": "Update API Key", "actionIds": actions});
    if back {
        props["backActionId"] = json!(view.hook("list", Value::Null));
    }
    kit::show(view, state, "Update API Key", ui::node("Form", props, all))
}

async fn save(payload: &Value, state: &mut Value, hash: &str) -> CoreResult {
    let mut body = entered(payload, state)?;
    body["disabled"] = json!(payload["formValues"][field_id(state, "disabled")] == true);
    let path = format!("keys/{}", kit::segment(hash)?);
    call(payload, Method::PATCH, &path, Some(body)).await.map_err(|reason| format!("Not saved. {reason}"))?;
    let next = match state["keys"].is_array() {
        true => keys_screen(payload, state).await,
        false => edit(payload, state, hash).await,
    };
    Ok(kit::with_notice(next, "API key updated", true))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(values: Value) -> CoreResult {
        entered(&json!({"formValues": values}), &json!({"form": 2}))
    }

    #[test]
    fn form_values_are_checked() {
        let body = form(json!({"name-2": " Ключ 👋 ", "limit-2": "$12.5", "limit_reset-2": "weekly", "include_byok_in_limit-2": true})).unwrap();
        assert_eq!(body, json!({"name": "Ключ 👋", "limit": 12.5, "limit_reset": "weekly", "include_byok_in_limit": true}));
        let empty = form(json!({"name-2": "a"})).unwrap();
        assert!(empty["limit"].is_null() && empty["limit_reset"].is_null());
        for bad in ["0", "-1", "ten", "NaN", "inf"] {
            assert!(form(json!({"name-2": "a", "limit-2": bad})).is_err(), "{bad}");
        }
        assert!(form(json!({"name-1": "of an older form"})).is_err());
    }

    #[test]
    fn expiration_is_read_in_local_time() {
        let now = chrono::Local::now();
        assert_eq!(expiry("  ", now), Ok(None));
        let day = expiry("2099-12-31", now).unwrap().unwrap();
        let back = chrono::DateTime::parse_from_rfc3339(&day).unwrap().with_timezone(&chrono::Local);
        assert_eq!(back.format("%Y-%m-%d %H:%M").to_string(), "2099-12-31 23:59");
        assert_eq!(expiry("2099-12-31T10:00:00Z", now).unwrap().unwrap(), "2099-12-31T10:00:00Z");
        assert!(expiry("2020-01-01", now).unwrap_err().contains("future"));
        assert!(expiry("tomorrow", now).unwrap_err().contains("2027-12-31"));
    }
}
