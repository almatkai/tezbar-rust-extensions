//! PX to Rem Converter: a number as pixels in rem, and as rem in pixels.
use crate::shared::{self, Step};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const TITLE: &str = "PX to REM";

/// Pixels of 1rem. A missing or unusable setting means the browser default.
fn base(payload: &Value) -> f64 {
    let setting = &payload["preferences"]["basePixel"];
    let number = setting.as_f64().or_else(|| shared::amount(setting.as_str()?));
    number.filter(|n| *n > 0.0 && n.is_finite()).unwrap_or(16.0)
}

fn show(state: &mut Value, base: f64) -> Value {
    let mut view = ui::View::default();
    let query = ui::text(shared::top(state), "q");
    // Before anything is typed, the two values that belong together.
    let input = if query.is_empty() { Some((base, 1.0)) } else { shared::amount(query).map(|n| (n, n)) };
    let children = match input {
        None => vec![ui::empty("List.EmptyView", "Type a number", "For example 24, 24px or 1.5rem", &[])],
        Some((px, rem)) => {
            let mut row = |id: &str, heading: &str, from: String, result: String| {
                let actions = vec![view.action(&format!("Copy {result}"), "copy", result.as_str())];
                ui::section(heading, vec![ui::list_item(id, &result, &from, None, actions)])
            };
            vec![
                row("rem", "To REM", format!("{}px", shared::short(px, 6)), format!("{}rem", shared::short(px / base, 6))),
                row("px", "To PX", format!("{}rem", shared::short(rem, 6)), format!("{}px", shared::short(rem * base, 6))),
            ]
        }
    };
    let props = shared::searchable(state, "Type a value in px or rem");
    let title = format!("{TITLE} (1rem = {}px)", shared::short(base, 4));
    shared::finish(view, state, &title, ui::node("List", props, children))
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    if let Step::Done(reply) = shared::step(ctx, op, payload, state, json!({})).await? {
        return Ok(reply);
    }
    Ok(show(state, base(payload)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unusable_base_means_sixteen() {
        for setting in [json!(null), json!(""), json!("0"), json!("-3"), json!("big"), json!(0)] {
            assert_eq!(base(&json!({"preferences": {"basePixel": setting}})), 16.0);
        }
        assert_eq!(base(&json!({"preferences": {"basePixel": "10px"}})), 10.0);
        assert_eq!(base(&json!({"preferences": {"basePixel": 18}})), 18.0);
    }
}
