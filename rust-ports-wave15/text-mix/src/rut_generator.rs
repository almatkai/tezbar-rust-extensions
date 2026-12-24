//! RUT Generator: Chilean tax numbers with a valid check digit, for test data.
use crate::shared::{self, ACT, RUN};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const COUNT: usize = 10;
const LOWEST: u64 = 1_000_000;
const HIGHEST: u64 = 30_000_000;

const FORMATS: [(&str, &str); 3] = [
    ("dots", "Dots and dash: 12.345.678-5"),
    ("dash", "Dash only: 12345678-5"),
    ("plain", "Digits only: 123456785"),
];

/// Modulo 11 with the weights 2 to 7 from the right.
fn check_digit(body: u64) -> char {
    let (mut rest, mut weight, mut sum) = (body, 2, 0);
    while rest > 0 {
        sum += rest % 10 * weight;
        rest /= 10;
        weight = if weight == 7 { 2 } else { weight + 1 };
    }
    match 11 - sum % 11 {
        11 => '0',
        10 => 'K',
        digit => char::from(b'0' + digit as u8),
    }
}

fn grouped(number: u64) -> String {
    let digits = number.to_string();
    let mut out = String::new();
    for (place, digit) in digits.chars().enumerate() {
        if place > 0 && (digits.len() - place).is_multiple_of(3) {
            out.push('.');
        }
        out.push(digit);
    }
    out
}

fn written(body: u64, format: &str) -> String {
    let check = check_digit(body);
    match format {
        "plain" => format!("{body}{check}"),
        "dash" => format!("{body}-{check}"),
        _ => format!("{}-{check}", grouped(body)),
    }
}

fn generate(state: &mut Value) -> Result<(), String> {
    let mut bodies: Vec<u64> = Vec::with_capacity(COUNT);
    while bodies.len() < COUNT {
        let body = LOWEST + shared::below(u128::from(HIGHEST - LOWEST + 1))? as u64;
        if !bodies.contains(&body) {
            bodies.push(body);
        }
    }
    state["bodies"] = json!(bodies);
    Ok(())
}

fn all(state: &Value) -> Vec<String> {
    let bodies = state["bodies"].as_array().into_iter().flatten().filter_map(Value::as_u64);
    bodies.map(|body| written(body, ui::text(state, "format"))).collect()
}

fn draw(state: &mut Value) -> Value {
    let mut view = View::default();
    let common = [view.action("Copy All RUTs", "copy-all", Value::Null), view.action("Generate New List", "new", Value::Null)];
    let rows = all(state)
        .iter()
        .enumerate()
        .map(|(place, rut)| {
            let mut actions = vec![view.action("Copy RUT", "copy", rut.as_str())];
            actions.extend_from_slice(&common);
            ui::list_item(&format!("rut-{place}"), rut, &format!("Test RUT {}", place + 1), None, actions)
        })
        .collect();
    let menu = view.dropdown("Format", ui::text(state, "format"), "format", FORMATS.into_iter());
    let props = json!({"searchBarPlaceholder": "Search generated RUTs", "searchBarAccessory": menu});
    let title = "Random test data. A number may belong to a real person.";
    let root = ui::node("List", props, vec![ui::section(title, rows)]);
    view.finish(state, "Generate RUT", root)
}

fn known(format: &str) -> &'static str {
    FORMATS.iter().find(|(id, _)| *id == format).map_or(FORMATS[0].0, |(id, _)| id)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN => {
            *state = json!({"format": known(shared::preference(payload, "defaultFormat"))});
            generate(state)?;
            Ok(draw(state))
        }
        ACT => match ui::route(state, payload) {
            Some((verb, data)) if verb == "copy" => ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Test RUT copied").await,
            Some((verb, _)) if verb == "copy-all" => {
                let ruts = all(state);
                ui::copy_text(ctx, &ruts.join("\n"), &format!("{} test RUTs copied", ruts.len())).await
            }
            Some((verb, _)) if verb == "format" => {
                state["format"] = json!(known(ui::text(&payload["formValues"], "value")));
                Ok(draw(state))
            }
            Some(_) => {
                generate(state)?;
                Ok(draw(state))
            }
            None => Ok(draw(state)),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_digits_match_known_numbers() {
        // 12.345.678-5 is the usual example. The others were worked out by hand.
        assert_eq!(check_digit(12_345_678), '5');
        assert_eq!(check_digit(11_111_111), '1');
        assert_eq!(check_digit(1_000_005), 'K');
        assert_eq!(check_digit(1_000_013), '0');
    }

    #[test]
    fn each_format_is_written_as_its_example() {
        for (id, title) in FORMATS {
            assert!(title.ends_with(&written(12_345_678, id)), "{title}");
        }
        assert_eq!(written(1_000_000, "dots").split_once('-').unwrap().0, "1.000.000");
    }

    #[test]
    fn a_list_holds_different_numbers_in_range() {
        let mut state = json!({"format": "plain"});
        generate(&mut state).unwrap();
        let mut bodies: Vec<u64> = state["bodies"].as_array().unwrap().iter().map(|b| b.as_u64().unwrap()).collect();
        bodies.sort_unstable();
        bodies.dedup();
        assert_eq!(bodies.len(), COUNT);
        assert!(bodies[0] >= LOWEST && bodies[COUNT - 1] <= HIGHEST);
    }
}
