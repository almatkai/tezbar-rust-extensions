//! Colours: conversion between notations, changes and contrast.
mod colour;

use crate::{play::put, shared};
use colour::{number, Colour};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

struct Field {
    id: &'static str,
    title: &'static str,
    hint: &'static str,
    start: &'static str,
}

const fn field(id: &'static str, title: &'static str, hint: &'static str) -> Field {
    Field { id, title, hint, start: "" }
}

struct Form {
    title: &'static str,
    button: &'static str,
    fields: &'static [Field],
}

const HEX: Form = Form {
    title: "Convert HEX to RGB and HSL",
    button: "Convert",
    fields: &[field("hex", "HEX", "#1e90ff"), Field { id: "alpha", title: "Alpha", hint: "0 to 1", start: "1" }],
};
const RGB: Form = Form {
    title: "Convert RGB to HEX and HSL",
    button: "Convert",
    fields: &[field("red", "Red", "0 to 255"), field("green", "Green", "0 to 255"), field("blue", "Blue", "0 to 255")],
};
const CONTRAST: Form = Form {
    title: "Contrast Ratio",
    button: "Calculate",
    fields: &[field("text", "Text Color", "#222222"), field("background", "Background Color", "white")],
};
const CHANGE: Form = Form {
    title: "Color Utilities",
    button: "Convert",
    fields: &[
        field("color", "Color", "#1e90ff, rgb(30, 144, 255) or dodgerblue"),
        field("lightenInput", "Lighten", "0 to 1, for example 0.2"),
        field("darkenInput", "Darken", "0 to 1, for example 0.2"),
        field("transparentizeInput", "Transparentize", "0 to 1, for example 0.5"),
    ],
};

fn form_of(command: &str) -> &'static Form {
    match command {
        "convert-hex" => &HEX,
        "convert-rgb" => &RGB,
        "contrast-ratio" => &CONTRAST,
        _ => &CHANGE,
    }
}

/// A field and what is wrong with it.
type Wrong = (&'static str, &'static str);

const NO_COLOUR: &str = "Enter a HEX, RGB or HSL color or a CSS color name";

fn typed<'a>(values: &'a Value, id: &str) -> &'a str {
    ui::text(values, id).trim()
}

fn colour(values: &Value, id: &'static str) -> Result<Colour, Wrong> {
    Colour::parse(typed(values, id)).ok_or((id, NO_COLOUR))
}

/// A share from 0 to 1, also with a decimal comma; `None` if the field is empty.
fn share(values: &Value, id: &'static str) -> Result<Option<f64>, Wrong> {
    let text = typed(values, id).replace(',', ".");
    if text.is_empty() {
        return Ok(None);
    }
    let share = text.parse::<f64>().ok().filter(|share| (0.0..=1.0).contains(share));
    share.map(Some).ok_or((id, "Enter a number from 0 to 1"))
}

/// Name, value to copy and the colour to show next to it.
type Row = (&'static str, String, Colour);

fn notations(colour: Colour) -> [Row; 3] {
    [("RGB", colour.css_rgb(), colour), ("HSL", colour.css_hsl(), colour), ("HEX", colour.hex(), colour)]
}

fn rows(command: &str, values: &Value) -> Result<Vec<Row>, Wrong> {
    match command {
        "convert-hex" => {
            let mut colour = Colour::from_hex(typed(values, "hex")).ok_or(("hex", "Enter 3, 4, 6 or 8 HEX digits"))?;
            // The field starts with 1, which must not hide an alpha inside the code itself.
            let alpha = share(values, "alpha")?.unwrap_or(1.0);
            if alpha < 1.0 {
                colour.alpha = alpha;
            }
            let [rgb, hsl, hex] = notations(colour);
            Ok(vec![rgb, hsl, hex])
        }
        "convert-rgb" => {
            let level = |id| typed(values, id).parse::<u8>().map_err(|_| (id, "Enter a whole number from 0 to 255"));
            let [rgb, hsl, hex] = notations(Colour::new(level("red")?, level("green")?, level("blue")?));
            Ok(vec![hex, hsl, rgb])
        }
        _ => {
            let colour = colour(values, "color")?;
            let mut changed: Vec<(&'static str, Colour)> = vec![("Original", colour)];
            if let Some(amount) = share(values, "lightenInput")?.filter(|amount| *amount > 0.0) {
                changed.push(("Lighten", colour.lighter(amount)));
            }
            if let Some(amount) = share(values, "darkenInput")?.filter(|amount| *amount > 0.0) {
                changed.push(("Darken", colour.lighter(-amount)));
            }
            if let Some(amount) = share(values, "transparentizeInput")?.filter(|amount| *amount > 0.0) {
                changed.push(("Transparentize", colour.clearer(amount)));
            }
            changed.extend([
                ("Complement", colour.complement()),
                ("Grayscale", colour.grey()),
                ("Invert", colour.inverted()),
                ("Readable Color", colour.readable()),
            ]);
            let text = |colour: &Colour| if colour.alpha < 1.0 { colour.css_rgb() } else { colour.hex() };
            Ok(changed.into_iter().map(|(name, colour)| (name, text(&colour), colour)).collect())
        }
    }
}

fn form(state: &mut Value, command: &str, wrong: Option<Wrong>) -> Value {
    let form = form_of(command);
    let mut view = View::default();
    let submit = view.submit(form.button, "submit", Value::Null);
    let mut nodes = vec![];
    for field in form.fields {
        if matches!(field.id, "lightenInput" | "transparentizeInput") {
            nodes.push(ui::node("Form.Separator", json!({}), vec![]));
        }
        let text = state["values"][field.id].as_str().unwrap_or(field.start);
        let mut props = json!({"id": field.id, "title": field.title, "placeholder": field.hint, "defaultValue": text});
        if let Some((_, reason)) = wrong.filter(|(id, _)| *id == field.id) {
            props["error"] = json!(reason);
        }
        nodes.push(ui::node("Form.TextField", props, vec![]));
    }
    let first = wrong.map_or(form.fields.first().map_or("", |field| field.id), |(id, _)| id);
    view.finish(state, form.title, ui::node("Form", json!({"actionIds": [submit], "focusedFieldId": first}), nodes))
}

fn results(state: &mut Value, rows: &[Row]) -> Value {
    let mut view = View::default();
    let back = view.callback("form", Value::Null);
    let again = view.action("Try Another Color", "form", Value::Null);
    let rows = rows
        .iter()
        .map(|(name, text, colour)| {
            let mut actions = vec![view.action("Copy to Clipboard", "copy", text.as_str())];
            for (other, value, _) in notations(*colour) {
                if value != *text {
                    actions.push(view.action(&format!("Copy as {other}"), "copy", value));
                }
            }
            actions.push(again.clone());
            let mut row = shared::row(name, text, name, &[], &actions);
            row["props"]["icon"] = json!({"source": "\u{25cf}", "tintColor": Colour { alpha: 1.0, ..*colour }.hex()});
            row
        })
        .collect();
    view.finish(state, "Results", ui::node("List", json!({"backActionId": back, "searchBarPlaceholder": "Filter results"}), rows))
}

fn contrast(state: &mut Value) -> Result<Value, Wrong> {
    let values = &state["values"];
    let (text, background) = (colour(values, "text")?, colour(values, "background")?);
    let ratio = text.over(&background).contrast(&background);
    // Cut, not rounded: 4.499 must not look like a pass.
    let shown = number((ratio * 100.0).floor() / 100.0, 2);
    let line = |name: &str, needed: f64| {
        let verdict = if ratio >= needed { "\u{2705} Pass" } else { "\u{274c} Fail" };
        format!("| {name} | {needed} : 1 | {verdict} |\n")
    };
    let markdown = format!(
        "# {shown} : 1\n\n`{}` on `{}`\n\n| Level | Needs | Result |\n| --- | --- | --- |\n{}{}{}{}\n\
         Large text is at least 18 pt, or 14 pt and bold. [How WCAG defines contrast](https://www.w3.org/WAI/WCAG21/Understanding/contrast-minimum.html)",
        text.css_rgb(),
        background.css_rgb(),
        line("AA", 4.5),
        line("AA, large text", 3.0),
        line("AAA", 7.0),
        line("AAA, large text", 4.5),
    );
    let mut view = View::default();
    let back = view.callback("form", Value::Null);
    let actions = [view.action("Copy Ratio", "copy", shown), view.action("Try Other Colors", "form", Value::Null)];
    let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions, "backActionId": back}), vec![]);
    Ok(view.finish(state, "Contrast Ratio", root))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({"values": {}});
            Ok(form(state, command, None))
        }
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, text)) if verb == "copy" => ui::copy_text(ctx, text.as_str().unwrap_or_default(), "Copied").await,
            Some((verb, _)) if verb == "submit" => {
                let kept: serde_json::Map<String, Value> = form_of(command)
                    .fields
                    .iter()
                    .map(|field| (field.id.to_owned(), json!(ui::bounded(ui::text(&payload["formValues"], field.id), 200))))
                    .collect();
                put(state, "values", kept);
                let shown = if command == "contrast-ratio" {
                    contrast(state)
                } else {
                    rows(command, &state["values"]).map(|rows| results(state, &rows))
                };
                Ok(shown.unwrap_or_else(|wrong| form(state, command, Some(wrong))))
            }
            _ => Ok(form(state, command, None)),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(command: &str, values: Value) -> Vec<String> {
        rows(command, &values).unwrap().into_iter().map(|(name, text, _)| format!("{name} {text}")).collect()
    }

    #[test]
    fn hex_and_rgb() {
        assert_eq!(texts("convert-hex", json!({"hex": "#1e90ff", "alpha": "0,5"}))[..2], ["RGB rgba(30, 144, 255, 0.5)", "HSL hsla(209.6, 100%, 55.9%, 0.5)"]);
        assert_eq!(texts("convert-hex", json!({"hex": "0008", "alpha": "1"}))[0], "RGB rgba(0, 0, 0, 0.533)");
        assert_eq!(texts("convert-rgb", json!({"red": " 30", "green": "144", "blue": "255"}))[0], "HEX #1e90ff");
    }

    #[test]
    fn mistakes_name_their_field() {
        let wrong = |command: &str, values: Value| rows(command, &values).unwrap_err().0;
        assert_eq!(wrong("convert-hex", json!({"hex": "ЖЖЖ"})), "hex");
        assert_eq!(wrong("convert-hex", json!({"hex": "fff", "alpha": "2"})), "alpha");
        assert_eq!(wrong("convert-rgb", json!({"red": "1", "green": "256", "blue": "0"})), "green");
        assert_eq!(wrong("color-utilities", json!({"color": "red", "darkenInput": "NaN"})), "darkenInput");
        assert_eq!(wrong("color-utilities", Value::Null), "color");
    }

    #[test]
    fn only_wanted_changes_are_listed() {
        assert_eq!(texts("color-utilities", json!({"color": "#c33", "lightenInput": "0"})).len(), 5);
        assert_eq!(texts("color-utilities", json!({"color": "#c33", "transparentizeInput": "0.25"}))[1], "Transparentize rgba(204, 51, 51, 0.75)");
    }
}
