//! Tints and Shades: ten steps from a colour to white and ten to black.
use crate::{
    color::{self, Rgb},
    shared::{self, Draw, Step},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const TITLE: &str = "Tints & Shades";

/// The colour from a hex code. An alpha part is left out.
fn base(text: &str) -> Option<Rgb> {
    let digits: String = text.chars().filter(|c| !c.is_whitespace() && *c != '#').collect();
    let opaque = match digits.len() {
        4 => digits.get(..3)?,
        8 => digits.get(..6)?,
        _ => &digits,
    };
    color::parse_hex(opaque)
}

/// Eleven steps by percentage: tints from white (0) to the colour (100), or shades from the
/// colour (0) to black (100).
fn steps(rgb: Rgb, tints: bool) -> Vec<(usize, String)> {
    let mix = |channel: u8, percent: usize| {
        let (channel, part) = (f64::from(channel), percent as f64 / 100.0);
        let value = if tints { 255.0 - (255.0 - channel) * part } else { channel * (1.0 - part) };
        value.round() as u8
    };
    (0..=10).map(|n| n * 10).map(|percent| (percent, color::hex(rgb.map(|channel| mix(channel, percent))))).collect()
}

/// Written by hand so that the steps keep their order.
fn as_json(name: &str, rgb: Rgb) -> String {
    let group = |tints: bool| {
        let steps: Vec<_> = steps(rgb, tints).into_iter().map(|(percent, hex)| format!("\"{percent}\":\"{hex}\"")).collect();
        steps.join(",")
    };
    format!("{{{}:{{\"tints\":{{{}}},\"shades\":{{{}}}}}}}", json!(name), group(true), group(false))
}

fn form(state: &mut Value) -> Value {
    let top = shared::top(state);
    let fields = vec![
        shared::text_field("name", "Name", ui::text(top, "name"), "A name for the color"),
        shared::text_field("hex", "Hex", ui::text(top, "hex"), "#1e90ff"),
    ];
    let mut view = ui::View::default();
    let ids = [view.submit("Generate Tints & Shades", "generate", Value::Null)];
    shared::finish(view, state, TITLE, ui::node("Form", json!({"actionIds": ids}), fields))
}

fn palette(state: &mut Value, name: &str, rgb: Rgb) -> Value {
    let mut view = ui::View::default();
    let all = as_json(name, rgb);
    let sections = [("Tints", true), ("Shades", false)].map(|(title, tints)| {
        let tiles = steps(rgb, tints).into_iter().map(|(percent, hex)| {
            let label = match (tints, percent) {
                (true, 100) | (false, 0) => "Base Color".to_owned(),
                (true, percent) => format!("+{}%", 100 - percent),
                (false, percent) => format!("-{percent}%"),
            };
            let actions = [view.action("Copy Hex Value", "copy", hex.as_str()), view.action("Copy JSON", "copy", all.as_str())];
            let props = json!({
                "id": format!("{title}-{percent}"),
                "title": hex.to_uppercase(),
                "subtitle": label,
                "content": {"color": hex},
                "actionIds": actions,
            });
            ui::node("Grid.Item", props, vec![])
        });
        shared::shelf(title, tiles.collect())
    });
    shared::finish(view, state, &format!("{TITLE}: {name}"), ui::node("Grid", json!({"columns": 7}), sections.into()))
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let first = match op {
        "extension:run-command" => json!({"name": shared::recall(ctx, "name").await, "hex": shared::recall(ctx, "hex").await}),
        _ => Value::Null,
    };
    let mut draw = Draw::default();
    match shared::step(ctx, op, payload, state, first).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Act(verb, _) if verb == "generate" => {
            let entry = |id: &str| ui::clean_line(ui::text(&payload["formValues"], id), 200);
            let (name, hex) = (entry("name"), entry("hex"));
            if name.is_empty() {
                return Err("Give the color a name".into());
            }
            let rgb = base(&hex).ok_or("The hex value needs 3 or 6 digits from 0 to 9 and A to F, such as #1e90ff")?;
            for (key, value) in [("name", &name), ("hex", &hex)] {
                shared::remember(ctx, key, value).await;
                shared::set(state, key, value.as_str());
            }
            shared::push(state, json!({"name": name, "base": color::hex(rgb)}));
            draw = Draw::said("Generated tints and shades");
        }
        _ => {}
    }
    let top = shared::top(state);
    let name = ui::text(top, "name").to_owned();
    let reply = match color::parse_hex(ui::text(top, "base")) {
        Some(rgb) => palette(state, &name, rgb),
        None => form(state),
    };
    Ok(draw.reply(reply, None))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_go_to_white_and_to_black() {
        let rgb = base("# 1e 90 ff").unwrap();
        let tints = steps(rgb, true);
        assert_eq!((tints.len(), &*tints[0].1, &*tints[5].1, &*tints[10].1), (11, "#ffffff", "#8fc8ff", "#1e90ff"));
        let shades = steps(rgb, false);
        assert_eq!((&*shades[0].1, &*shades[5].1, &*shades[10].1), ("#1e90ff", "#0f4880", "#000000"));
    }

    #[test]
    fn hex_codes_are_checked() {
        assert_eq!([base("#abc"), base("abcd"), base("AABBCC80")], [Some([170, 187, 204]); 3]);
        for bad in ["", "#", "12345", "синий", "🎨🎨", "éé"] {
            assert_eq!(base(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_json_is_valid_and_ordered() {
        let text = as_json("My \"blue\"", [30, 144, 255]);
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["My \"blue\""]["tints"]["100"], "#1e90ff");
        assert_eq!(value["My \"blue\""]["shades"]["0"], "#1e90ff");
        assert!(text.find("\"20\"").unwrap() < text.find("\"100\"").unwrap());
    }
}
