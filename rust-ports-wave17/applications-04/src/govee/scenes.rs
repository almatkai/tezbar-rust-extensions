//! Scenarios: what several lights do at once. A setting for all lights, and one for each light that
//! counts more.
//!
//! `{"id", "title", "icon", "fade", "all": setting, "devices": [{"id", "own": setting}]}` with a
//! setting `{"power": bool, "brightness": 0-100, "color": "#RRGGBB"}` where each part may be `null`.
use super::{cloud::Cloud, colors, lights::{self, Order}};
use crate::kit::{array, Fault};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui::{clean_line, text};

pub const COLOR: &str = "Enter a color as #RRGGBB, or leave it empty.";
pub const BRIGHTNESS: &str = "Enter a whole number from 0 to 100, or leave it empty.";

/// Reads one setting from a form. `names` are the ids of its fields for power, brightness and colour.
pub fn setting(form: &Value, names: [&'static str; 3]) -> Result<Value, Vec<(&'static str, String)>> {
    let [power, brightness, color] = names.map(|name| text(form, name).trim());
    let mut errors = vec![];
    let power = match power {
        "on" => json!(true),
        "off" => json!(false),
        _ => Value::Null,
    };
    let level = brightness.parse::<u8>().ok().filter(|level| *level <= 100);
    if level.is_none() && !brightness.is_empty() {
        errors.push((names[1], BRIGHTNESS.into()));
    }
    let tint = colors::parse(color).map(colors::hex);
    if tint.is_none() && !color.is_empty() {
        errors.push((names[2], COLOR.into()));
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let setting = json!({"power": power, "brightness": level, "color": tint});
    Ok(if setting.as_object().is_some_and(|parts| parts.values().all(Value::is_null)) { Value::Null } else { setting })
}

/// The field values that show a setting.
pub fn fields(setting: &Value, names: [&str; 3]) -> Value {
    let power = match setting["power"].as_bool() {
        Some(true) => "on",
        Some(false) => "off",
        None => "ignore",
    };
    let brightness = setting["brightness"].as_u64().map(|level| level.to_string()).unwrap_or_default();
    json!({names[0]: power, names[1]: brightness, names[2]: text(setting, "color")})
}

/// Reads the whole form. `own` holds the settings of single lights by id.
pub fn scenario(form: &Value, own: &Value) -> Result<Value, Vec<(&'static str, String)>> {
    let title = clean_line(text(form, "title"), 200);
    let mut errors = if title.is_empty() { vec![("title", "Enter a name for the scenario.".to_owned())] } else { vec![] };
    let all = setting(form, ["power", "brightness", "color"]).unwrap_or_else(|more| {
        errors.extend(more);
        Value::Null
    });
    if !errors.is_empty() {
        return Err(errors);
    }
    let devices: Vec<Value> = array(&form["devices"]).iter().filter_map(Value::as_str).map(|id| json!({"id": id, "own": own[id]})).collect();
    Ok(json!({"title": title, "icon": clean_line(text(form, "icon"), 40), "fade": form["fade"] == true, "all": all, "devices": devices}))
}

/// What a part of the scenario comes to for its lights, each value once.
pub fn outcome(scenario: &Value, part: &str) -> Vec<Value> {
    let mut found = vec![];
    for device in array(&scenario["devices"]) {
        let value = [&device["own"][part], &scenario["all"][part]].into_iter().find(|value| !value.is_null()).cloned().unwrap_or_default();
        if !value.is_null() && !found.contains(&value) {
            found.push(value);
        }
    }
    found
}

fn orders(setting: &Value, fade: bool) -> impl Iterator<Item = Order> {
    let brightness = setting["brightness"].as_u64().map(|level| Order::Brightness(level.min(100) as u8));
    let color = colors::parse(text(setting, "color")).map(|color| if fade { Order::Fade(color) } else { Order::Color(color) });
    [setting["power"].as_bool().map(Order::Power), brightness, color].into_iter().flatten()
}

/// The orders by the place of the light in `known`: first what all share, then what is their own.
fn plan(scenario: &Value, known: &[Value]) -> Vec<(usize, Order)> {
    let devices: Vec<(usize, &Value)> = array(&scenario["devices"])
        .iter()
        .filter_map(|device| Some((known.iter().position(|light| lights::key(light) == text(device, "id").to_lowercase())?, &device["own"])))
        .collect();
    let fade = scenario["fade"] == true;
    let shared = devices.iter().flat_map(|(place, own)| {
        let part = |part: &str| if own[part].is_null() { scenario["all"][part].clone() } else { Value::Null };
        let rest = json!({"power": part("power"), "brightness": part("brightness"), "color": part("color")});
        orders(&rest, fade).map(|order| (*place, order)).collect::<Vec<_>>()
    });
    let single = devices.iter().flat_map(|(place, own)| orders(own, fade).map(|order| (*place, order)));
    shared.chain(single).collect()
}

/// Gives all orders one after the other. A light that refuses one gets no more, the others do.
pub async fn run(ctx: &ExtensionContext, cloud: Option<&Cloud>, scenario: &Value, known: &[Value]) -> Result<(), Fault> {
    let present = array(&scenario["devices"]).iter().filter(|device| known.iter().any(|light| lights::key(light) == text(device, "id").to_lowercase())).count();
    if present == 0 {
        return Err(Fault::titled("No Lights", "None of the lights of this scenario can be reached at the moment."));
    }
    let mut failed: Vec<(usize, Fault)> = vec![];
    for (place, order) in plan(scenario, known) {
        if failed.iter().any(|(light, _)| *light == place) {
            continue;
        }
        match lights::send(ctx, cloud, &known[place], order).await {
            Ok(()) => tokio::time::sleep(Duration::from_millis(100)).await,
            Err(fault) => failed.push((place, fault)),
        }
    }
    match failed.first() {
        None => Ok(()),
        Some((_, fault)) => Err(Fault::titled("Not All Lights Followed", format!("{} of {present} failed. {}", failed.len(), fault.message))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forms_are_checked() {
        let form = json!({"title": " Movie ", "icon": "star", "power": "on", "brightness": "20", "color": "#ff8000", "fade": true, "devices": ["a", "b"]});
        let own = json!({"b": {"power": false, "brightness": null, "color": null}});
        let read = scenario(&form, &own).unwrap();
        assert_eq!((&read["title"], &read["all"], &read["devices"][0]["own"]), (&json!("Movie"), &json!({"power": true, "brightness": 20, "color": "#FF8000"}), &Value::Null));
        assert_eq!(read["devices"][1]["own"]["power"], false);
        assert_eq!(scenario(&json!({"title": "x", "power": "ignore"}), &own).unwrap()["all"], Value::Null);
        let errors = scenario(&json!({"title": " ", "brightness": "101", "color": "red"}), &own).unwrap_err();
        assert_eq!(errors.iter().map(|(field, _)| *field).collect::<Vec<_>>(), ["title", "brightness", "color"]);
        for bad in ["-1", "1.5", "x", "300"] {
            assert!(setting(&json!({"b": bad}), ["a", "b", "c"]).is_err(), "{bad}");
        }
        let shown = fields(&read["all"], ["a", "b", "c"]);
        assert_eq!(shown, json!({"a": "on", "b": "20", "c": "#FF8000"}));
        assert_eq!(setting(&shown, ["a", "b", "c"]).unwrap(), read["all"]);
    }

    #[test]
    fn own_settings_count_more() {
        let scenario = json!({"fade": true, "all": {"power": true, "brightness": 50, "color": null}, "devices": [
            {"id": "a", "own": null}, {"id": "gone", "own": null}, {"id": "b", "own": {"power": null, "brightness": 10, "color": "#00FF00"}},
        ]});
        let known = [json!({"id": "B"}), json!({"id": "a"})];
        let plan: Vec<String> = plan(&scenario, &known)
            .into_iter()
            .map(|(place, order)| match order {
                Order::Power(on) => format!("{place} power {on}"),
                Order::Brightness(level) => format!("{place} level {level}"),
                Order::Fade(color) => format!("{place} fade {color:x}"),
                _ => "other".into(),
            })
            .collect();
        assert_eq!(plan, ["1 power true", "1 level 50", "0 power true", "0 level 10", "0 fade ff00"]);
        assert_eq!(outcome(&scenario, "brightness"), [json!(50), json!(10)]);
        assert_eq!(outcome(&scenario, "color"), [json!("#00FF00")]);
        assert!(outcome(&Value::Null, "color").is_empty());
    }
}
