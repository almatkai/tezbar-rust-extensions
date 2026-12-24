//! Earlier values of the two generators that keep a history, and the list that shows them.
use crate::shared;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const STORE: &str = "history";
const DEFAULT_SIZE: usize = 20;
/// More rows than this only slow the list down.
const MAX_SIZE: usize = 500;

/// How many earlier values to keep; `None` when the history is switched off.
pub fn size(payload: &Value) -> Option<usize> {
    let preferences = &payload["preferences"];
    if preferences["history"] == false {
        return None;
    }
    let size = match &preferences["historySize"] {
        Value::Number(number) => number.as_u64().and_then(|n| usize::try_from(n).ok()),
        other => other.as_str().and_then(|text| text.trim().parse().ok()),
    };
    Some(size.unwrap_or(DEFAULT_SIZE).min(MAX_SIZE))
}

fn entries(store: &Value, key: &str) -> Vec<String> {
    let saved = store[key].as_array().into_iter().flatten();
    saved.filter_map(|v| v.as_str().map(str::to_owned)).collect()
}

/// Puts a new value first. One more than `size` is kept, because the newest is on show already.
fn add(mut list: Vec<String>, value: &str, size: usize) -> Vec<String> {
    list.retain(|old| old != value);
    list.insert(0, value.to_owned());
    list.truncate(size + 1);
    list
}

pub async fn record(ctx: &ExtensionContext, key: &'static str, value: &str, size: Option<usize>) -> Result<(), String> {
    let value = value.to_owned();
    let change = move |store: &mut Value| {
        match size {
            // Switching the history off forgets the values of every command.
            None => *store = json!({}),
            Some(0) => {}
            Some(size) => store[key] = json!(add(entries(store, key), &value, size)),
        }
        Ok(())
    };
    sdk::update_store(ctx, STORE, change).await.map(drop)
}

/// Deletes the values that `keep` rejects.
async fn prune(ctx: &ExtensionContext, key: &'static str, keep: impl Fn(&str) -> bool + Send + 'static) -> Result<(), String> {
    let change = move |store: &mut Value| {
        let mut list = entries(store, key);
        list.retain(|value| keep(value));
        store[key] = json!(list);
        Ok(())
    };
    sdk::update_store(ctx, STORE, change).await.map(drop)
}

/// Earlier values without the one on show.
pub async fn earlier(ctx: &ExtensionContext, key: &str, current: &str, size: Option<usize>) -> Vec<String> {
    let Some(size) = size.filter(|size| *size > 0) else {
        return vec![];
    };
    let store = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let mut list = entries(&store, key);
    list.retain(|value| value != current);
    list.truncate(size);
    list
}

/// The two actions of an earlier value that change the history.
pub fn actions(view: &mut View, value: &str) -> [String; 2] {
    let ids = [view.action("Remove Entry", "remove", value), view.action("Clear History", "clear", Value::Null)];
    let from = view.actions.len() - ids.len();
    for action in &mut view.actions[from..] {
        action["style"] = json!("destructive");
    }
    ids
}

/// Handles "remove" and "clear". True when the list has to be drawn again.
pub async fn change(ctx: &ExtensionContext, key: &'static str, verb: &str, data: &Value, current: &str) -> Result<bool, String> {
    let value = data.as_str().unwrap_or_default().to_owned();
    let (question, button) = match verb {
        "remove" => (format!("Remove {value} from the history?"), "Remove Entry"),
        _ => ("Remove every earlier value from the history?".to_owned(), "Clear History"),
    };
    if !shared::confirm(ctx, &question, button).await? {
        return Ok(false);
    }
    if verb == "remove" {
        prune(ctx, key, move |entry| entry != value).await?;
    } else {
        let current = current.to_owned();
        prune(ctx, key, move |entry| entry == current).await?;
    }
    Ok(true)
}

/// Saves a new value and draws the list. A history that cannot be saved does not hide the value.
pub async fn show_new<F>(ctx: &ExtensionContext, key: &'static str, value: &str, size: Option<usize>, draw: F) -> CoreResult
where
    F: FnOnce(Vec<String>) -> Value,
{
    let saved = record(ctx, key, value, size).await;
    let reply = draw(earlier(ctx, key, value, size).await);
    Ok(match saved {
        Ok(()) => reply,
        Err(_) => shared::with_notice(reply, "The history could not be saved", false),
    })
}

pub fn section(rows: Vec<Value>) -> Value {
    ui::section("History", rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_value_comes_first_once() {
        let list = ["a", "b", "c"].map(str::to_owned).to_vec();
        assert_eq!(add(list.clone(), "c", 5), ["c", "a", "b"]);
        assert_eq!(add(list, "d", 1), ["d", "a"]);
    }

    #[test]
    fn a_strange_size_falls_back_to_the_default() {
        let size = |on: Value, text: Value| size(&json!({"preferences": {"history": on, "historySize": text}}));
        assert_eq!(size(json!(true), json!("7")), Some(7));
        assert_eq!(size(json!(true), json!(" 0 ")), Some(0));
        for bad in [json!(""), json!("-1"), json!("2.5"), json!("много"), Value::Null] {
            assert_eq!(size(json!(true), bad), Some(DEFAULT_SIZE));
        }
        assert_eq!(size(json!(true), json!("99999")), Some(MAX_SIZE));
        assert_eq!(size(json!(false), json!("7")), None);
    }
}
