//! Dice & Coin: three no-view commands that answer with one short line.
use crate::random;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const FACES: [&str; 6] = ["\u{2680}", "\u{2681}", "\u{2682}", "\u{2683}", "\u{2684}", "\u{2685}"];

fn coin() -> Result<String, String> {
    random::pick(&["\u{24bd}  Heads", "\u{24c9}  Tails"]).map(str::to_owned)
}

fn die() -> Result<String, String> {
    let index = random::between(0, FACES.len() as i64 - 1)? as usize;
    Ok(format!("{}  You rolled {}", FACES[index], index + 1))
}

/// A whole number typed as text. `6.0` and `1e3` count, as they do upstream.
fn whole(value: &Value) -> Option<i64> {
    let text = match value {
        Value::String(text) => text.trim().to_owned(),
        Value::Number(number) => number.to_string(),
        _ => return None,
    };
    text.parse().ok().or_else(|| {
        let number: f64 = text.parse().ok()?;
        (number.fract() == 0.0 && number.abs() <= 9_007_199_254_740_992.0).then_some(number as i64)
    })
}

fn range(preferences: &Value) -> Result<(i64, i64), &'static str> {
    let min = whole(&preferences["min"]).ok_or("Min must be a whole number.")?;
    let max = whole(&preferences["max"]).ok_or("Max must be a whole number.")?;
    if min >= max {
        return Err("Min must be smaller than Max.");
    }
    Ok((min, max))
}

fn custom(preferences: &Value, state: &mut Value) -> CoreResult {
    match range(preferences) {
        Ok((min, max)) => {
            let value = random::between(min, max)?;
            Ok(sdk::no_view(&format!("\u{2b21}  {value} (from {min} to {max})")))
        }
        // A view instead of a passing notice, so that the settings are one key press away.
        Err(problem) => {
            let mut view = ui::View::default();
            let actions = [view.action("Open Settings", "settings", Value::Null)];
            let markdown = format!(
                "# The die needs a valid range\n\n{problem}\n\nSet Min and Max for Throw Custom Dice in the extension settings, then throw again."
            );
            let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
            let mut reply = view.finish(state, "Throw Custom Dice", root);
            reply["refreshMs"] = Value::Null;
            Ok(reply)
        }
    }
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        "extension:run-command" => match command {
            "toss-coin" => Ok(sdk::no_view(&coin()?)),
            "throw-dice" => Ok(sdk::no_view(&die()?)),
            "throw-custom-dice" => custom(&payload["preferences"], state),
            _ => Err("Unknown command".into()),
        },
        "extension:invoke-action" if ui::route(state, payload).is_some() => {
            crate::open_settings(ctx).await
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_die_shows_the_face_it_names_and_every_face_comes_up() {
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..500 {
            let text = die().unwrap();
            let number: usize = text.chars().last().unwrap().to_digit(10).unwrap() as usize;
            assert!(text.starts_with(FACES[number - 1]), "{text}");
            seen.insert(number);
        }
        assert_eq!(seen.into_iter().collect::<Vec<_>>(), [1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn both_sides_of_the_coin_come_up() {
        let seen: std::collections::BTreeSet<_> = (0..200).map(|_| coin().unwrap()).collect();
        assert_eq!(seen.len(), 2);
    }

    #[test]
    fn ranges_accept_whole_numbers_only() {
        let check = |min: &str, max: &str| range(&json!({"min": min, "max": max}));
        assert_eq!(check(" -5 ", "20"), Ok((-5, 20)));
        assert_eq!(check("1.0", "1e3"), Ok((1, 1000)));
        assert_eq!(range(&json!({"min": 2, "max": 4})), Ok((2, 4)));
        assert_eq!(check("-9223372036854775808", "9223372036854775807"), Ok((i64::MIN, i64::MAX)));
        for (min, max) in [("6", "6"), ("7", "6"), ("", "6"), ("1", "1.5"), ("NaN", "6"), ("1", "inf"),
            ("один", "6"), ("1", "🎲"), ("1", "99999999999999999999")]
        {
            assert!(check(min, max).is_err(), "{min} {max}");
        }
        assert!(range(&Value::Null).is_err());
    }
}