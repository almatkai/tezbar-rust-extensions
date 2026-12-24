//! Rule of Three: finds X when A is to B as C is to X.
use crate::shared::{self, number_text};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const FIELDS: [(&str, &str, &str); 3] = [("a", "A", "1920"), ("b", "B", "1080"), ("c", "C", "960")];

/// `None` for an empty field.
fn number(raw: &str) -> Result<Option<f64>, &'static str> {
    let text = raw.trim();
    if text.is_empty() {
        return Ok(None);
    }
    if text.contains(',') {
        return Err("Write decimals with a point and leave out thousands separators, like 1920.5");
    }
    let plain = text.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | '+' | '-' | 'e' | 'E'));
    text.parse().ok().filter(|n: &f64| plain && n.is_finite()).map(Some).ok_or("Enter a number")
}

struct Proportion {
    /// A, B and C as typed, and what is wrong with each.
    raw: [String; 3],
    errors: [Option<&'static str>; 3],
    /// C × B, and X.
    result: Option<(f64, f64)>,
}

fn solve(values: &Value) -> Proportion {
    let raw = FIELDS.map(|(id, ..)| ui::text(values, id).trim().to_owned());
    let read = [number(&raw[0]), number(&raw[1]), number(&raw[2])];
    let mut errors = [read[0].err(), read[1].err(), read[2].err()];
    let result = match read {
        [Ok(Some(0.0)), ..] => {
            errors[0] = Some("A cannot be 0");
            None
        }
        [Ok(Some(a)), Ok(Some(b)), Ok(Some(c))] => Some((c * b, c * b / a)),
        _ => None,
    };
    if result.is_some_and(|(product, x)| !product.is_finite() || !x.is_finite()) {
        errors[2] = Some("The result is too large");
        return Proportion { raw, errors, result: None };
    }
    Proportion { raw, errors, result }
}

fn actions(view: &mut ui::View, x: Option<&str>) -> Vec<String> {
    let mut ids = vec![];
    if x.is_some() {
        ids.push(view.submit("Copy X", "copy", Value::Null));
    }
    ids.push(view.submit("Show Explanation", "explain", Value::Null));
    shared::shortcut(view, &["cmd"], "i");
    ids.push(view.submit("Swap A and B", "swap", json!(["a", "b"])));
    shared::shortcut(view, &["cmd"], "s");
    ids.push(view.submit("Swap A and C", "swap", json!(["a", "c"])));
    shared::shortcut(view, &["cmd", "opt"], "s");
    if x.is_some() {
        ids.push(view.submit("Use X as C", "use-x", Value::Null));
        shared::shortcut(view, &["cmd", "shift"], "s");
    }
    ids
}

/// `shown` holds what the fields contained before an action changed them.
fn form(state: &mut Value, shown: Option<&Value>) -> Value {
    let proportion = solve(&state["values"]);
    let x = proportion.result.map(|(_, x)| number_text(x));
    let mut view = ui::View::default();
    let ids = actions(&mut view, x.as_deref());
    let mut children = vec![shared::description("", "A is to B as C is to X")];
    for (index, (id, title, placeholder)) in FIELDS.into_iter().enumerate() {
        let value = ui::text(&state["values"], id);
        let mut field = shared::field("Form.TextField", id, title, value, placeholder);
        field["props"]["actionId"] = json!(view.callback("typed", id));
        if let Some(error) = proportion.errors[index] {
            field["props"]["error"] = json!(error);
        }
        if let Some(shown) = shown {
            shared::replace_text(&mut field, ui::text(shown, id), value);
        }
        children.push(field);
    }
    children.push(ui::node("Form.Separator", json!({}), vec![]));
    children.push(shared::description("X", x.as_deref().unwrap_or("Enter A, B and C")));
    if let Some(x) = &x {
        let [a, b, c] = &proportion.raw;
        children.push(shared::description("Formula", &format!("X = C × B ÷ A = {c} × {b} ÷ {a} = {x}")));
    }
    view.finish(state, "Rule of Three", ui::node("Form", json!({"actionIds": ids}), children))
}

fn explanation(state: &mut Value) -> Value {
    let Proportion { raw: [a, b, c], result, .. } = solve(&state["values"]);
    let mut view = ui::View::default();
    let mut text = String::from("# How it works\n\nTwo ratios are equal when A ÷ B is the same as C ÷ X. Multiply across, and the missing value is:\n\n```\nX = C × B ÷ A\n```\n\n");
    let mut ids = vec![];
    if let Some((product, x)) = result {
        let (product, x) = (number_text(product), number_text(x));
        text.push_str(&format!(
            "| | First | Second |\n|---|---|---|\n| Known pair | A = {a} | B = {b} |\n| New pair | C = {c} | **X = {x}** |\n\n1. Multiply C by B: {c} × {b} = {product}\n2. Divide by A: {product} ÷ {a} = **{x}**\n"
        ));
        ids.push(view.action("Copy X", "copy", Value::Null));
    } else {
        text.push_str("For example, if 2 pens cost 3, then 6 pens cost 6 × 3 ÷ 2 = 9.\n\nFill in A, B and C to see the steps for your numbers.\n");
    }
    ids.push(view.action("Back to Calculator", "back", Value::Null));
    let back = view.callback("back", Value::Null);
    let root = ui::node("Detail", json!({"markdown": text, "actionIds": ids, "backActionId": back}), vec![]);
    view.finish(state, "Rule of Three", root)
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        "extension:run-command" => {
            state["values"] = json!({"a": "", "b": "", "c": ""});
            return Ok(form(state, None));
        }
        "extension:invoke-action" => {}
        _ => return Ok(sdk::unchanged()),
    }
    let Some((verb, data)) = ui::route(state, payload) else { return Ok(form(state, None)) };
    let submitted = &payload["formValues"];
    for (id, ..) in FIELDS {
        if let Some(text) = submitted[id].as_str() {
            state["values"][id] = json!(ui::bounded(text, 400));
        }
    }
    let shown = state["values"].clone();
    match verb.as_str() {
        "typed" => {
            if let Some(id) = data.as_str() {
                state["values"][id] = json!(ui::bounded(ui::text(submitted, "value"), 400));
            }
            Ok(form(state, None))
        }
        "swap" => {
            if let (Some(one), Some(two)) = (data[0].as_str(), data[1].as_str()) {
                (state["values"][one], state["values"][two]) = (shown[two].clone(), shown[one].clone());
            }
            Ok(form(state, Some(&shown)))
        }
        "copy" | "use-x" => {
            let (_, x) = solve(&shown).result.ok_or("Enter A, B and C first")?;
            let x = number_text(x);
            if verb == "copy" {
                return ui::copy_text(ctx, &x, &format!("Copied {x}")).await;
            }
            state["values"]["c"] = json!(x);
            Ok(form(state, Some(&shown)))
        }
        "explain" => Ok(explanation(state)),
        _ => Ok(form(state, None)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn x(a: &str, b: &str, c: &str) -> Option<String> {
        solve(&json!({"a": a, "b": b, "c": c})).result.map(|(_, x)| number_text(x))
    }

    #[test]
    fn proportions_are_solved() {
        assert_eq!(x("1920", "1080", "960").as_deref(), Some("540"));
        assert_eq!(x(" -2 ", "0.5", "1e3").as_deref(), Some("-250"));
        assert_eq!(x("3", "1", "1").as_deref(), Some("0.3333333333333333"));
        assert_eq!(x("3", "1", ""), None);
    }

    #[test]
    fn wrong_numbers_are_explained() {
        let errors = |a: &str, b: &str, c: &str| solve(&json!({"a": a, "b": b, "c": c})).errors;
        assert_eq!(errors("0", "", ""), [Some("A cannot be 0"), None, None]);
        assert!(errors("1,5", "два", "👋").iter().all(Option::is_some));
        assert!(errors("nan", "inf", "1e999").iter().all(Option::is_some));
        assert_eq!(errors("1e-300", "1e300", "1e300"), [None, None, Some("The result is too large")]);
    }
}
