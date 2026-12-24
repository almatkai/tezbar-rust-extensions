//! Dynamic Font Size: a CSS `clamp()` that grows from one font size to another between two
//! viewport widths.
use crate::shared::{self, Step};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const TITLE: &str = "Dynamic Font Size";
/// Pixels of 1rem.
const REM: f64 = 16.0;
/// Field id, title, and the first value in pixels.
const FIELDS: [(&str, &str, &str); 4] = [
    ("minViewportWidth", "Minimum Viewport Width", "500"),
    ("maxViewportWidth", "Maximum Viewport Width", "1200"),
    ("minFontSize", "Minimum Font Size", "16"),
    ("maxFontSize", "Maximum Font Size", "48"),
];

fn four(value: f64) -> String {
    shared::short(value, 4)
}

/// The function in rem, which keeps following the reader's own font size.
fn clamp([min_width, max_width, min_size, max_size]: [f64; 4]) -> Result<String, String> {
    if max_width <= min_width {
        return Err("The maximum viewport width must be greater than the minimum".into());
    }
    let slope = (max_size - min_size) / (max_width - min_width);
    let start = min_size - min_width * slope;
    // A size may also shrink on wide screens; the bounds of clamp() still go from small to large.
    let (low, high) = (min_size.min(max_size), min_size.max(max_size));
    Ok(format!("clamp({}rem, {}rem + {}vw, {}rem)", four(low), four(start), four(slope * 100.0), four(high)))
}

fn generate(form: &Value) -> Result<String, String> {
    let unit = if form["unit"] == "rem" { 1.0 } else { REM };
    let mut values = [0.0; 4];
    for (value, (id, title, _)) in values.iter_mut().zip(FIELDS) {
        let number = shared::decimal(ui::text(form, id)).filter(|n| *n > 0.0);
        *value = number.ok_or_else(|| format!("{title} must be a number greater than 0"))? / unit;
    }
    clamp(values)
}

/// `typed` is set when the numbers on screen should change to the other unit.
fn show(state: &mut Value, unit: &str, typed: Option<&Value>) -> Value {
    let mut view = ui::View::default();
    let ids = [view.submit("Generate and Copy", "generate", Value::Null), view.submit("Convert Values to the Other Unit", "convert", Value::Null)];
    let units = [("px", "Pixels"), ("rem", "REM")];
    let mut fields = vec![
        ui::node("Form.Description", json!({"text": "Creates a font size that grows with the viewport, using the CSS clamp() function."}), vec![]),
        shared::choices("unit", "Measurement Unit", unit, &units),
    ];
    for (id, title, value) in FIELDS {
        let mut field = shared::text_field(id, title, value, "A number, such as 16");
        if let Some(typed) = typed {
            let shown = ui::text(typed, id);
            // Something that is not a number stays as it was typed.
            let converted = shared::decimal(shown).map(|n| four(if unit == "rem" { n / REM } else { n * REM }));
            shared::replace_text(&mut field, shown, converted.as_deref().unwrap_or(shown));
        }
        fields.push(field);
    }
    shared::finish(view, state, TITLE, ui::node("Form", json!({"actionIds": ids}), fields))
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let form = &payload["formValues"];
    match shared::step(ctx, op, payload, state, json!({})).await? {
        Step::Done(reply) => Ok(reply),
        Step::Act(verb, _) if verb == "generate" => {
            let css = generate(form)?;
            ui::copy_text(ctx, &css, &format!("Copied {css}")).await
        }
        Step::Act(verb, _) if verb == "convert" => {
            let other = if form["unit"] == "rem" { "px" } else { "rem" };
            Ok(show(state, other, Some(form)))
        }
        _ => Ok(show(state, "px", None)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(unit: &str, values: [&str; 4]) -> Value {
        let mut form = json!({"unit": unit});
        for ((id, ..), value) in FIELDS.iter().zip(values) {
            form[*id] = json!(value);
        }
        form
    }

    #[test]
    fn sizes_become_a_clamp_in_rem() {
        let expected = "clamp(1rem, -0.4286rem + 4.5714vw, 3rem)";
        assert_eq!(generate(&form("px", ["500", "1200", "16", "48"])).as_deref(), Ok(expected));
        assert_eq!(generate(&form("rem", ["31,25", "75", "1", "3"])).as_deref(), Ok(expected));
        let shrinking = generate(&form("px", ["500", "1200", "48", "16"])).unwrap();
        assert!(shrinking.starts_with("clamp(1rem, ") && shrinking.ends_with("vw, 3rem)") && shrinking.contains("+ -4.5714vw"));
    }

    #[test]
    fn unusable_values_are_named() {
        assert!(generate(&form("px", ["500", "1200", "", "48"])).unwrap_err().contains("Minimum Font Size"));
        assert!(generate(&form("px", ["500", "ой", "16", "48"])).unwrap_err().contains("Maximum Viewport Width"));
        assert!(generate(&form("px", ["0", "1200", "16", "48"])).is_err());
        assert!(generate(&form("px", ["500", "500", "16", "48"])).unwrap_err().contains("greater than the minimum"));
    }
}
