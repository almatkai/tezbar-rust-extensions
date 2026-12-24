//! Clipboard Utilities: adds up, multiplies or averages copied items, or folds them with a
//! JavaScript function.
//!
//! Tezbar shows extensions only the current clipboard, so this command collects what is copied
//! while it is open. The items live in the session and are never written to disk.
use crate::{
    js,
    shared::{self, fixed, plural, shortcut},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const MOST: usize = 100;
/// Bytes in one item.
const LONGEST: usize = 100_000;
const KINDS: [(&str, &str); 4] = [("+", "Add (+)"), ("*", "Multiply (×)"), ("Average", "Average"), ("custom", "Custom Action")];

/// The same reading of numbers as in JavaScript, so that built-in and custom actions agree.
/// `None` for anything else, also for an empty item, which JavaScript takes for 0.
fn number(raw: &str) -> Option<f64> {
    let text = raw.trim();
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'+' | b'-' | b'e' | b'E')) {
        return None;
    }
    text.parse().ok().filter(|n: &f64| n.is_finite())
}

fn numbers(items: &[&str]) -> Result<Vec<f64>, String> {
    let read = |item: &&str| number(item).ok_or_else(|| format!("“{}” is not a number. Remove it from the list or write it like 1234.5.", shared::glimpse(item, 40)));
    items.iter().map(read).collect()
}

fn calculate(kind: &str, code: &str, strings: bool, items: &[&str]) -> Result<String, String> {
    if kind == "custom" {
        if code.trim().is_empty() {
            return Err("Write a function, such as (a, b) => a + b".into());
        }
        let items = if strings { json!(items) } else { json!(numbers(items)?) };
        return js::reduce(code, &items);
    }
    let items = numbers(items)?;
    let mut result: f64 = if kind == "*" { items.iter().product() } else { items.iter().sum() };
    if kind == "Average" {
        result /= items.len() as f64;
    }
    if !result.is_finite() {
        return Err("The result is too large".into());
    }
    // The engine writes the number as every JavaScript program would, such as 1e+21.
    js::reduce("", &json!([result]))
}

fn items(state: &Value) -> Vec<&str> {
    state["items"].as_array().into_iter().flatten().filter_map(Value::as_str).collect()
}

/// Puts new texts at the top, newest first.
fn add(state: &mut Value, texts: impl IntoIterator<Item = String>) -> usize {
    let new: Vec<String> = texts.into_iter().filter(|text| !text.trim().is_empty() && text.len() <= LONGEST).collect();
    let count = new.len();
    let all: Vec<Value> = new.iter().rev().map(|text| json!(text)).chain(items(state).into_iter().map(Value::from)).take(MOST).collect();
    state["items"] = Value::Array(all);
    count
}

/// Tells copied texts apart without keeping each of them twice.
fn mark(text: &str) -> Value {
    json!([text.len(), text.chars().take(200).collect::<String>(), text.chars().rev().take(200).collect::<String>()])
}

/// Adds the clipboard if something else was copied since the last look, and says whether it did.
async fn collect(ctx: &ExtensionContext, state: &mut Value) -> Result<bool, String> {
    let text = shared::clipboard_text(ctx).await?;
    if state["seen"] == mark(&text) {
        return Ok(false);
    }
    state["seen"] = mark(&text);
    if text.len() > LONGEST {
        return Err("The copied text is too long to collect. The limit is 100 KB.".into());
    }
    Ok(add(state, [text]) > 0)
}

fn list(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let common = |view: &mut ui::View| {
        let ids = [view.action("Add Copied Text", "collect", Value::Null), view.action("Type Items", "type", Value::Null)];
        shortcut(view, &["cmd"], "n");
        ids
    };
    let items = items(state);
    let mut rows = vec![];
    for (index, text) in items.iter().enumerate() {
        let mut ids = vec![view.action("Choose Up To This Item", "choose", index)];
        ids.push(view.action("Remove from List", "remove", index));
        shortcut(&mut view, &["ctrl"], "x");
        if text.trim().lines().count() > 1 {
            ids.push(view.action("Split Into Lines", "split", index));
        }
        ids.extend(common(&mut view));
        ids.push(view.action("Clear List", "clear", Value::Null));
        let note = if number(text).is_some() { "number" } else { "text" };
        rows.push(ui::list_item(&format!("item-{index}"), &shared::glimpse(text, 120), "", Some(note), ids));
    }
    let root = if rows.is_empty() {
        let ids = common(&mut view);
        let text = "Copy numbers or texts one after another while this command is open. Tezbar does not give extensions its clipboard history.";
        ui::node("List", json!({}), vec![ui::empty("List.EmptyView", "Nothing collected yet", text, &ids)])
    } else {
        let title = format!("{}, newest first. Copy more and they appear here.", plural(rows.len(), "item"));
        ui::node("List", json!({"searchBarPlaceholder": "Search items"}), vec![ui::section(&title, rows)])
    };
    view.finish(state, "Clipboard Items", root)
}

fn action_form(state: &mut Value, error: Option<&str>) -> Value {
    let mut view = ui::View::default();
    let ids = [view.submit("Perform Action", "perform", Value::Null)];
    let kind = state["kind"].as_str().unwrap_or("+").to_owned();
    let mut choice = shared::choices("action", "Action", &kind, KINDS.into_iter());
    choice["props"]["actionId"] = json!(fixed(&mut view, "kind"));
    let mut children = vec![choice];
    if kind == "custom" {
        let mut code = shared::field("Form.TextField", "custom-action", "Function (JavaScript)", ui::text(state, "code"), "(a, b) => a + b");
        if let Some(error) = error {
            code["props"]["error"] = json!(error);
        }
        children.push(code);
        children.push(shared::checkbox("is-strings", "", "Are these strings?", state["strings"] == true));
    }
    let chosen: Vec<String> = items(state).iter().take(count(state)).map(|text| shared::glimpse(text, 40)).collect();
    let mut shown = chosen.iter().take(20).cloned().collect::<Vec<_>>().join("\n");
    if chosen.len() > 20 {
        shown.push_str(&format!("\nand {} more", chosen.len() - 20));
    }
    children.push(shared::description(&plural(chosen.len(), "item"), &shown));
    let back = view.callback("back", Value::Null);
    view.finish(state, "Perform Action", ui::node("Form", json!({"actionIds": ids, "backActionId": back}), children))
}

fn typing_form(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let ids = [view.submit("Add Items", "add", Value::Null)];
    let field = shared::field("Form.TextArea", "lines", "Items", "", "One item per line");
    let back = view.callback("back", Value::Null);
    view.finish(state, "Type Items", ui::node("Form", json!({"actionIds": ids, "backActionId": back}), vec![field]))
}

/// How many items from the top were chosen.
fn count(state: &Value) -> usize {
    state["chosen"].as_u64().unwrap_or(0) as usize
}

fn draw(state: &mut Value) -> Value {
    match ui::text(state, "screen") {
        "action" => action_form(state, None),
        "type" => typing_form(state),
        _ => list(state),
    }
}

async fn perform(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let values = &payload["formValues"];
    if let Some(code) = values["custom-action"].as_str() {
        state["code"] = json!(ui::bounded(code, 20_000));
        state["strings"] = json!(values["is-strings"] == true);
    }
    let kind = values["action"].as_str().or_else(|| state["kind"].as_str()).unwrap_or("+").to_owned();
    state["kind"] = json!(kind);
    let (code, strings) = (ui::text(state, "code").to_owned(), state["strings"] == true);
    let chosen: Vec<String> = items(state).into_iter().take(count(state)).map(str::to_owned).collect();
    let result = shared::compute(move || {
        let chosen: Vec<&str> = chosen.iter().map(String::as_str).collect();
        calculate(&kind, &code, strings, &chosen)
    })
    .await?;
    match result {
        Ok(text) => {
            shared::copy(ctx, &text).await?;
            // The result is not a new item.
            state["seen"] = mark(&text);
            Ok(shared::with_notice(action_form(state, None), &format!("Copied the result: {}", shared::glimpse(&text, 100)), true))
        }
        Err(reason) if state["kind"] == "custom" => Ok(shared::with_notice(action_form(state, Some(&reason)), &reason, false)),
        Err(reason) => Err(reason),
    }
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value, verb: &str, data: &Value) -> CoreResult {
    let index = data.as_u64().unwrap_or(u64::MAX) as usize;
    match verb {
        "choose" => (state["chosen"], state["screen"]) = (json!(index.saturating_add(1)), json!("action")),
        "remove" | "split" => {
            let mut left: Vec<String> = items(state).into_iter().map(str::to_owned).collect();
            if index < left.len() {
                let text = left.remove(index);
                if verb == "split" {
                    let lines = text.lines().map(|line| line.trim().to_owned()).filter(|line| !line.is_empty());
                    left.splice(index..index, lines);
                    left.truncate(MOST);
                }
            }
            state["items"] = json!(left);
        }
        "clear" => state["items"] = json!([]),
        "collect" => {
            state["seen"] = Value::Null;
            if !collect(ctx, state).await? {
                return Err("There is no text on the clipboard".into());
            }
        }
        "type" => state["screen"] = json!("type"),
        "add" => {
            let text = ui::text(&payload["formValues"], "lines").to_owned();
            if add(state, text.lines().take(MOST).map(|line| line.trim().to_owned())) == 0 {
                return Err("Enter at least one item".into());
            }
            state["screen"] = Value::Null;
        }
        "back" => state["screen"] = Value::Null,
        "kind" => {
            state["kind"] = payload["formValues"]["value"].clone();
        }
        "perform" => return perform(ctx, payload, state).await,
        _ => {}
    }
    Ok(draw(state))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        shared::RUN => {
            state["items"] = json!([]);
            // A clipboard that cannot be read is no reason not to open: items can be typed.
            let problem = collect(ctx, state).await.err();
            let view = list(state);
            Ok(match problem {
                Some(reason) => shared::with_notice(view, &reason, false),
                None => view,
            })
        }
        // A form works on the items as they were when it opened.
        shared::REFRESH if state["screen"].is_null() => match collect(ctx, state).await {
            Ok(true) => Ok(list(state)),
            Ok(false) => Ok(sdk::unchanged()),
            Err(reason) => Ok(shared::with_notice(list(state), &reason, false)),
        },
        shared::ACTION => match ui::route(state, payload) {
            Some((verb, data)) => act(ctx, payload, state, &verb, &data).await,
            None => Ok(draw(state)),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn items_are_calculated() {
        let items = ["0.1", " 0.2\n", "-3e2"];
        assert_eq!(calculate("+", "", false, &items).as_deref(), Ok("-299.7"));
        assert_eq!(calculate("*", "", false, &["2", "3", "4"]).as_deref(), Ok("24"));
        assert_eq!(calculate("Average", "", false, &["1", "2"]).as_deref(), Ok("1.5"));
        assert_eq!(calculate("+", "", false, &["7"]).as_deref(), Ok("7"));
        assert_eq!(calculate("custom", "(a, b) => a + ', ' + b", true, &["я", "👋"]).as_deref(), Ok("я, 👋"));
        assert_eq!(calculate("custom", "Math.pow", false, &["2", "3"]).as_deref(), Ok("8"));
    }

    #[test]
    fn mistakes_name_the_item() {
        assert!(calculate("+", "", false, &["1", "два"]).unwrap_err().contains("“два”"));
        for wrong in ["", "1,5", "1 000", "NaN", "Infinity", "0x10", "👋", "."] {
            assert_eq!(number(wrong), None, "{wrong}");
        }
        assert!(calculate("custom", " ", true, &["a"]).is_err());
        assert!(calculate("custom", "(a, b) => {", true, &["a", "b"]).is_err());
    }

    #[test]
    fn the_newest_item_is_on_top() {
        let mut state = json!({"items": ["old"]});
        assert_eq!(add(&mut state, ["a".into(), " ".into(), "b".into(), "x".repeat(LONGEST + 1)]), 2);
        assert_eq!(state["items"], json!(["b", "a", "old"]));
        add(&mut state, (0..200).map(|n| n.to_string()));
        assert_eq!(items(&state).len(), MOST);
    }
}
