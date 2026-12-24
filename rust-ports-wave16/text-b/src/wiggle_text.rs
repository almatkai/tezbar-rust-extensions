//! Create Wiggle: repeats a text on many lines whose indentation swings out and back.
use crate::shared::{self, plural};
use serde_json::{json, Value};
use std::{f64::consts::PI, ops::RangeInclusive};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const RANGE: RangeInclusive<usize> = 3..=100;
const LONGEST: usize = 20_000;
const CURVES: [(&str, &str); 7] = [
    ("quadratic", "Quadratic"),
    ("linear", "Linear"),
    ("sine", "Sine"),
    ("cubic", "Cubic"),
    ("exponential", "Exponential"),
    ("quartIn", "Ease in"),
    ("quartOut", "Ease out"),
];

/// How far a curve has come at `x`, both from 0 to 1.
fn curve(name: &str, x: f64) -> f64 {
    // The slow start of a curve, mirrored for its second half.
    let both_ends = |start: fn(f64) -> f64| if x < 0.5 { start(2.0 * x) / 2.0 } else { 1.0 - start(2.0 - 2.0 * x) / 2.0 };
    match name {
        "linear" => x,
        "sine" => (1.0 - (PI * x).cos()) / 2.0,
        "cubic" => both_ends(|t| t.powi(3)),
        "exponential" => both_ends(|t| if t == 0.0 { 0.0 } else { 2f64.powf(10.0 * t - 10.0) }),
        "quartIn" => x.powi(4),
        "quartOut" => 1.0 - (1.0 - x).powi(4),
        _ => both_ends(|t| t * t),
    }
}

fn wiggle(text: &str, height: usize, width: usize, ease: &str) -> String {
    let indent = |line: usize| {
        let spaces = curve(ease, line as f64 / height as f64) * width as f64;
        // A tenth of a space is the smallest step that counts.
        ((spaces * 10.0).round() / 10.0).ceil() as usize
    };
    let lines = (0..height).chain((0..height).rev());
    lines.map(|line| format!("{}{text}\n", " ".repeat(indent(line)))).collect()
}

fn size(raw: &str) -> Result<usize, &'static str> {
    let number: f64 = raw.trim().parse().map_err(|_| "Enter a number")?;
    if number.fract() != 0.0 || !number.is_finite() {
        return Err("Enter a whole number");
    }
    if number < *RANGE.start() as f64 || number > *RANGE.end() as f64 {
        return Err("Enter a number from 3 to 100");
    }
    Ok(number as usize)
}

fn form(state: &mut Value, errors: &Value) -> Value {
    let mut view = ui::View::default();
    let ids = [view.submit("Copy Wiggle", "copy", Value::Null)];
    let mut fields = vec![
        shared::field("Form.TextField", "textfield", "Wiggle text", "", "Enter text"),
        shared::field("Form.TextField", "height", "Wiggle height", "20", "Number between 3 and 100"),
        shared::field("Form.TextField", "width", "Wiggle width", "20", "Number between 3 and 100"),
        shared::choices("ease", "Curve type", "quadratic", CURVES.into_iter()),
        shared::description("", "The height is the number of lines out, and as many come back."),
    ];
    for field in &mut fields {
        if let Some(error) = field["props"]["id"].as_str().and_then(|id| errors[id].as_str()) {
            field["props"]["error"] = json!(error);
        }
    }
    view.finish(state, "Create Wiggle", ui::node("Form", json!({"actionIds": ids}), fields))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        shared::RUN => return Ok(form(state, &Value::Null)),
        shared::ACTION => {}
        _ => return Ok(sdk::unchanged()),
    }
    if ui::route(state, payload).is_none() {
        return Ok(form(state, &Value::Null));
    }
    let values = &payload["formValues"];
    let text = ui::clean_line(ui::text(values, "textfield"), LONGEST);
    let (height, width) = (size(ui::text(values, "height")), size(ui::text(values, "width")));
    let missing = if text.is_empty() { Some("Enter some text") } else { None };
    let (Ok(lines), Ok(spaces), None) = (height, width, missing) else {
        let errors = json!({"textfield": missing, "height": height.err(), "width": width.err()});
        return Ok(form(state, &errors));
    };
    shared::copy(ctx, &wiggle(&text, lines, spaces, ui::text(values, "ease"))).await?;
    // The form is drawn again without the errors of an earlier try.
    Ok(shared::with_notice(form(state, &Value::Null), &format!("Copied {}", plural(lines * 2, "line")), true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_swing_out_and_back() {
        assert_eq!(wiggle("я", 3, 3, "linear"), "я\n я\n  я\n  я\n я\nя\n");
        let indents = |ease: &str| -> Vec<usize> {
            wiggle("x", 4, 10, ease).lines().take(4).map(|line| line.len() - 1).collect()
        };
        assert_eq!(indents("quadratic"), [0, 2, 5, 9]);
        assert_eq!(indents("sine"), [0, 2, 5, 9]);
        assert_eq!(indents("cubic"), [0, 1, 5, 10]);
        assert_eq!(indents("exponential"), [0, 1, 5, 10]);
        assert_eq!(indents("quartIn"), [0, 0, 1, 4]);
        assert_eq!(indents("quartOut"), [0, 7, 10, 10]);
    }

    #[test]
    fn sizes_are_checked() {
        assert_eq!(size(" 20 "), Ok(20));
        for wrong in ["", "two", "2", "101", "3.5", "-5", "inf", "NaN", "1e99", "👋"] {
            assert!(size(wrong).is_err(), "{wrong}");
        }
    }
}
