//! Rollcast: rolls such as 2d20, d8 and d20:adv, listed one by one.
use crate::{
    kit,
    random::{self, Source},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const MAX_DICE: u64 = 1000;
const MAX_SIDES: u64 = 1_000_000;
const LISTED: usize = 100;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    Plain,
    Advantage,
    Disadvantage,
}

#[derive(Debug, PartialEq)]
struct Dice {
    times: u64,
    sides: u64,
    mode: Mode,
}

fn parse(input: &str) -> Result<Dice, String> {
    let format = || "Write the roll like 2d20, d8, d20:adv or 3d6:dis".to_owned();
    let input = input.trim().to_lowercase();
    let (dice, mode) = match input.split_once(':') {
        None => (input.as_str(), Mode::Plain),
        Some((dice, "adv")) => (dice, Mode::Advantage),
        Some((dice, "dis")) => (dice, Mode::Disadvantage),
        Some(_) => return Err(format()),
    };
    let (times, sides) = dice.split_once('d').ok_or_else(format)?;
    if !(times.bytes().chain(sides.bytes()).all(|b| b.is_ascii_digit())) || sides.is_empty() {
        return Err(format());
    }
    let times = if times.is_empty() { Some(1) } else { times.parse().ok() };
    match (times, sides.parse().ok()) {
        (Some(times @ 1..=MAX_DICE), Some(sides @ 1..=MAX_SIDES)) => Ok(Dice { times, sides, mode }),
        _ => Err(format!("Use 1 to {MAX_DICE} dice with 1 to {MAX_SIDES} sides each")),
    }
}

/// The total and one line per die.
fn roll(dice: &Dice, random: Source) -> Result<(u64, Vec<String>), String> {
    let mut total = 0;
    let mut lines = vec![];
    for _ in 0..dice.times {
        let first = random(dice.sides)? + 1;
        let (value, line) = if dice.mode == Mode::Plain {
            (first, first.to_string())
        } else {
            let second = random(dice.sides)? + 1;
            let (value, name) = match dice.mode {
                Mode::Disadvantage => (first.min(second), "disadvantage"),
                _ => (first.max(second), "advantage"),
            };
            (value, format!("{value}, from {first} and {second} with {name}"))
        };
        total += value;
        lines.push(line);
    }
    Ok((total, lines))
}

fn show(state: &mut Value) -> Value {
    let mut view = View::default();
    let mut actions = vec![view.submit("Roll", "roll", Value::Null)];
    let mut fields = vec![
        ui::node("Form.TextField", json!({"id": "dice", "title": "Dice", "placeholder": "2d20"}), vec![]),
        kit::description("", "Examples: 2d20, 3d6, d8, d20:adv for advantage, d6:dis for disadvantage"),
    ];
    let last = &state["last"];
    if let Some(total) = last["total"].as_u64() {
        actions.push(kit::keyed(&mut view, "Copy Result", ("copy", json!(total.to_string())), &["cmd", "opt"], "c"));
        fields.push(ui::node("Form.Separator", json!({}), vec![]));
        fields.push(kit::description("Last Roll", ui::text(last, "input")));
        fields.push(kit::description("Total", &total.to_string()));
        for (index, line) in last["rolls"].as_array().into_iter().flatten().enumerate() {
            fields.push(kit::description(&format!("Roll {}", index + 1), line.as_str().unwrap_or_default()));
        }
        let hidden = last["hidden"].as_u64().unwrap_or(0);
        if hidden > 0 {
            fields.push(kit::description("", &format!("{hidden} more rolls are counted in the total")));
        }
    }
    let root = ui::node("Form", json!({"actionIds": actions}), fields);
    view.finish(state, "Dice Roll", root)
}

async fn submit(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let input = ui::text(&payload["formValues"], "dice").trim();
    let dice = parse(input)?;
    let (total, mut lines) = roll(&dice, &mut random::below)?;
    let hidden = lines.len().saturating_sub(LISTED);
    lines.truncate(LISTED);
    state["last"] = json!({"input": input, "total": total, "rolls": lines, "hidden": hidden});
    let reply = show(state);
    if payload["preferences"]["copy_to_clipboard"] != true {
        return Ok(reply);
    }
    Ok(if kit::copied(ctx, &total.to_string()).await {
        kit::with_notice(reply, &format!("You rolled {total}, copied"), true)
    } else {
        kit::with_notice(reply, &format!("You rolled {total}, but it could not be copied"), false)
    })
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => Ok(show(state)),
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, _)) if verb == "roll" => submit(ctx, payload, state).await,
            Some((verb, total)) if verb == "copy" => {
                let total = total.as_str().unwrap_or_default();
                ui::copy_text(ctx, total, &format!("Copied {total}")).await
            }
            _ => Ok(show(state)),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notation() {
        assert_eq!(parse("2d20"), Ok(Dice { times: 2, sides: 20, mode: Mode::Plain }));
        assert_eq!(parse(" D6:adv "), Ok(Dice { times: 1, sides: 6, mode: Mode::Advantage }));
        assert_eq!(parse("3d6:dis"), Ok(Dice { times: 3, sides: 6, mode: Mode::Disadvantage }));
        for bad in ["", "d", "20", "2d", "2d6+1", "d6:max", "d6:", "0d6", "d0", "1001d6", "-1d6", "2к6", "🎲", "99999999999999999999999d6"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn advantage_keeps_the_better_die() {
        let run = |input: &str| {
            let mut script = [3, 16, 9, 0].into_iter();
            roll(&parse(input).unwrap(), &mut |_| Ok(script.next().unwrap())).unwrap()
        };
        assert_eq!(run("d20:adv"), (17, vec!["17, from 4 and 17 with advantage".into()]));
        assert_eq!(run("2d20:dis").0, 4 + 1);
        assert_eq!(run("3d20"), (4 + 17 + 10, vec!["4".into(), "17".into(), "10".into()]));
    }
}
