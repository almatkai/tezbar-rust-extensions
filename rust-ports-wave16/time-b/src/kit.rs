//! Small pieces the extensions share: saved lists, confirmation, notices, fields and details.
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

pub fn new_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let millis = chrono::Utc::now().timestamp_millis();
    format!("{millis:x}-{:x}", NEXT.fetch_add(1, Ordering::Relaxed))
}

/// The list saved under `key`. Anything unexpected is an error, never an empty list:
/// an empty list would be written back over the user's data.
pub fn parse<T: DeserializeOwned>(store: &Value, key: &str) -> Result<Vec<T>, String> {
    match &store[key] {
        Value::Null => Ok(vec![]),
        saved => serde_json::from_value(saved.clone()).map_err(|error| error.to_string()),
    }
}

fn unreadable(ctx: &ExtensionContext, name: &str, reason: &str) -> String {
    let file = ctx.paths.data_dir.join(name).join("storage.json");
    format!(
        "The saved data could not be read, so it was left as it is. Repair or remove this file:\n{}\n({reason})",
        file.display()
    )
}

pub async fn store(ctx: &ExtensionContext, name: &str) -> CoreResult {
    sdk::read_store(ctx, name).await.map_err(|error| unreadable(ctx, name, &error))
}

pub async fn load<T: DeserializeOwned>(ctx: &ExtensionContext, name: &str, key: &str) -> Result<Vec<T>, String> {
    parse(&store(ctx, name).await?, key).map_err(|error| unreadable(ctx, name, &error))
}

/// Changes a saved list as one step. An error from `change` leaves the file untouched.
pub async fn edit<T, F>(ctx: &ExtensionContext, name: &str, key: &'static str, change: F) -> Result<(), String>
where
    T: DeserializeOwned + Serialize,
    F: FnOnce(&mut Vec<T>) -> Result<(), String> + Send + 'static,
{
    // Read first, so that a damaged file is explained rather than reported as a JSON error.
    load::<T>(ctx, name, key).await?;
    sdk::update_store(ctx, name, move |store| {
        let mut list = parse::<T>(store, key)?;
        change(&mut list)?;
        store[key] = serde_json::to_value(list).map_err(|error| error.to_string())?;
        Ok(())
    })
    .await
    .map(|_| ())
}

/// Moves the item at `index` by one place; at either end nothing happens.
pub fn shift<T>(list: &mut [T], index: Option<usize>, up: bool) {
    let Some(index) = index else { return };
    let other = if up { index.checked_sub(1) } else { Some(index + 1) };
    if let Some(other) = other.filter(|other| *other < list.len()) {
        list.swap(index, other);
    }
}

pub async fn confirm(ctx: &ExtensionContext, question: &str, detail: &str, button: &str) -> Result<bool, String> {
    let options = json!({"title": question, "message": question, "detail": detail, "buttons": ["Cancel", button]});
    let reply = ctx.host("host.dialog.confirm", options).await?;
    Ok(reply == true || reply["response"] == 1)
}

pub async fn open_settings(ctx: &ExtensionContext) -> CoreResult {
    ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    Ok(sdk::unchanged())
}

pub async fn paste(ctx: &ExtensionContext, text: &str) -> Result<(), String> {
    let reply = ctx.host("host.clipboard.pasteText", json!({"text": text})).await?;
    ui::checked(reply, "Tezbar could not paste into the other app").map(|_| ())
}

/// Copies a result that the screen shows as well, and says how that went.
pub async fn copied(ctx: &ExtensionContext, text: &str, reply: Value, title: &str) -> Value {
    let copy = sdk::copy(ctx, text).await;
    match copy.and_then(|answer| ui::checked(answer, "Tezbar could not write to the clipboard")) {
        Ok(_) => notice(reply, title, true),
        Err(error) => notice(reply, &error, false),
    }
}

/// An action whose id is its verb, for a screen that is drawn again every second.
pub fn fixed(view: &mut View, title: &str, verb: &str, data: Value) -> String {
    view.routes.insert(verb.into(), json!({"verb": verb, "data": data}));
    view.actions.push(json!({"kind": "action", "id": verb, "title": title}));
    verb.into()
}

/// Rows of names and values beside a `Detail` or a `List.Item.Detail`. An empty name is a line.
pub fn metadata(owner: &str, rows: &[(&str, String)]) -> Value {
    let rows = rows
        .iter()
        .map(|(title, text)| match *title {
            "" => ui::node(&format!("{owner}.Metadata.Separator"), json!({}), vec![]),
            title => ui::node(&format!("{owner}.Metadata.Label"), json!({"title": title, "text": text}), vec![]),
        })
        .collect();
    ui::node(&format!("{owner}.Metadata"), json!({}), rows)
}

/// Adds a short notice to a reply. An empty one adds nothing.
pub fn notice(mut reply: Value, title: &str, success: bool) -> Value {
    if !title.is_empty() {
        let style = if success { "success" } else { "failure" };
        reply["effects"] = json!([{"kind": "toast", "style": style, "title": title}]);
    }
    reply
}

/// A screen that only explains a problem.
pub fn problem(mut view: View, state: &mut Value, title: &str, reason: &str, settings: bool) -> Value {
    let mut actions = vec![];
    if settings {
        actions.push(view.action("Open Settings", "settings", Value::Null));
    }
    actions.push(view.action("Refresh", "refresh", Value::Null));
    let markdown = format!("# {title}\n\n{}", ui::escape_markdown(reason).replace('\n', "\n\n"));
    view.finish(state, title, ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]))
}

pub fn field(kind: &str, id: &str, title: &str, default: &str, placeholder: &str) -> Value {
    ui::node(
        kind,
        json!({"id": id, "title": title, "defaultValue": default, "placeholder": placeholder}),
        vec![],
    )
}

pub fn choice(id: &str, title: &str, default: &str, options: &[(&str, &str)]) -> Value {
    let items = options
        .iter()
        .map(|(value, title)| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![]))
        .collect();
    ui::node("Form.Dropdown", json!({"id": id, "title": title, "defaultValue": default}), items)
}

/// Marks a field as wrong. What the user typed stays in the form.
pub fn with_error(mut field: Value, error: Option<&String>) -> Value {
    if let Some(error) = error {
        field["props"]["error"] = json!(error);
    }
    field
}

pub fn typed(payload: &Value, id: &str) -> String {
    ui::clean_line(ui::text(&payload["formValues"], id), 500)
}

/// The flag of an ISO 3166 two-letter code, or nothing.
pub fn flag(code: &str) -> String {
    if code.len() != 2 || !code.bytes().all(|b| b.is_ascii_alphabetic()) {
        return String::new();
    }
    code.to_ascii_uppercase()
        .bytes()
        .filter_map(|b| char::from_u32(0x1F1E6 + u32::from(b - b'A')))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_missing_data_counts_as_empty() {
        assert_eq!(parse::<String>(&json!({}), "names"), Ok(vec![]));
        assert_eq!(parse::<String>(&json!({"names": ["Ann"]}), "names"), Ok(vec!["Ann".into()]));
        assert!(parse::<String>(&json!({"names": "Ann"}), "names").is_err());
        assert!(parse::<String>(&json!({"names": [1]}), "names").is_err());
    }

    #[test]
    fn moving_stops_at_the_ends() {
        let mut list = [1, 2, 3];
        shift(&mut list, Some(0), true);
        shift(&mut list, Some(2), false);
        shift(&mut list, None, true);
        assert_eq!(list, [1, 2, 3]);
        shift(&mut list, Some(1), true);
        assert_eq!(list, [2, 1, 3]);
    }

    #[test]
    fn flags_need_two_letters() {
        assert_eq!(flag("kz"), "\u{1F1F0}\u{1F1FF}");
        for bad in ["", "K", "KAZ", "К", "1a"] {
            assert_eq!(flag(bad), "");
        }
    }
}