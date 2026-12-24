//! Swiss Dummy Data: social security numbers (AHV, AHVN13) with a valid check digit, for tests.
use crate::{barcode, history, shared::{self, ACT, RUN}};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const HISTORY: &str = "history-ssn";

/// 756 for Switzerland, nine free digits and the check digit that EAN-13 also uses.
fn number(free: u32) -> String {
    let body = format!("756{free:09}");
    let digits: Vec<u8> = body.bytes().map(|b| b - b'0').collect();
    let part = |from: usize, to: usize| body.get(from..to).unwrap_or_default();
    format!("{}.{}.{}.{}{}", part(0, 3), part(3, 7), part(7, 11), part(11, 12), barcode::check_digit(&digits))
}

fn random() -> Result<String, String> {
    shared::below(1_000_000_000).map(|free| number(free as u32))
}

fn compact(value: &str) -> String {
    value.chars().filter(char::is_ascii_digit).collect()
}

fn value_actions(view: &mut View, value: &str, again: &str) -> Vec<String> {
    let plain = compact(value);
    vec![
        view.action("Copy to Clipboard", "copy", value),
        view.action("Paste in Active App", "paste", value),
        view.action("Copy Without Dots", "copy", plain.as_str()),
        view.action("Paste Without Dots", "paste", plain),
        again.to_owned(),
    ]
}

fn draw(state: &mut Value, current: &str, earlier: Vec<String>) -> Value {
    let mut view = View::default();
    let again = view.action("Generate New SSN", "new", Value::Null);
    let newest = value_actions(&mut view, current, &again);
    let newest = ui::list_item("new", current, "Test SSN", None, newest);
    let title = "Random test data. A number may belong to a real person.";
    let mut children = vec![ui::section(title, vec![newest])];
    if !earlier.is_empty() {
        let rows = earlier.iter().map(|value| {
            let mut actions = value_actions(&mut view, value, &again);
            actions.extend(history::actions(&mut view, value));
            ui::list_item(value, value, "Test SSN", None, actions)
        });
        children.push(history::section(rows.collect()));
    }
    state["current"] = json!(current);
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search generated numbers"}), children);
    view.finish(state, "Generate SSN", root)
}

async fn renew(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let value = random()?;
    let size = history::size(payload);
    history::show_new(ctx, HISTORY, &value, size, |earlier| draw(state, &value, earlier)).await
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN => renew(ctx, payload, state).await,
        ACT => {
            let Some((verb, data)) = ui::route(state, payload) else {
                return Ok(sdk::unchanged());
            };
            let text = data.as_str().unwrap_or_default();
            match verb.as_str() {
                "copy" => ui::copy_text(ctx, text, "Test SSN copied").await,
                "paste" => {
                    shared::paste(ctx, text).await?;
                    Ok(ui::hud("Test SSN pasted"))
                }
                "new" => renew(ctx, payload, state).await,
                _ => {
                    let current = ui::text(state, "current").to_owned();
                    if !history::change(ctx, HISTORY, &verb, &data, &current).await? {
                        return Ok(sdk::unchanged());
                    }
                    let earlier = history::earlier(ctx, HISTORY, &current, history::size(payload)).await;
                    Ok(draw(state, &current, earlier))
                }
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_digits_match_the_published_example() {
        assert_eq!(number(921_707_698), "756.9217.0769.85");
        assert_eq!(compact(&number(0)).len(), 13);
        assert_eq!(compact("756.9217.0769.85"), "7569217076985");
    }

    #[test]
    fn random_numbers_have_the_right_form() {
        for _ in 0..50 {
            let value = random().unwrap();
            assert!(value.starts_with("756.") && value.len() == 16, "{value}");
        }
    }
}
