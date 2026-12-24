//! Tabletop Dice Roller: dice notation with arithmetic, and a history of the rolls.
use crate::{
    kit,
    random::{self, Source},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const FIELD: &str = "diceRoll";
const MAX_INPUT: usize = 300;
const MAX_DEPTH: usize = 50;
const HISTORY: usize = 50;
const NOT_UNDERSTOOD: &str = "That is not a dice roll. Try 2d6 + 3.";

struct Parser<'a> {
    input: Vec<char>,
    at: usize,
    depth: usize,
    random: Source<'a>,
    rolls: Vec<String>,
}

impl Parser<'_> {
    fn peek(&mut self) -> Option<char> {
        while self.input.get(self.at).is_some_and(|c| c.is_whitespace()) {
            self.at += 1;
        }
        self.input.get(self.at).copied()
    }

    fn take(&mut self, wanted: char) -> bool {
        let found = self.peek() == Some(wanted);
        self.at += usize::from(found);
        found
    }

    fn digits(&mut self) -> String {
        let digits: String = self.input[self.at..].iter().take_while(|c| c.is_ascii_digit()).collect();
        self.at += digits.len();
        digits
    }

    fn sum(&mut self) -> Result<f64, String> {
        let mut value = self.product()?;
        loop {
            if self.take('+') {
                value += self.product()?;
            } else if self.take('-') {
                value -= self.product()?;
            } else {
                return Ok(value);
            }
        }
    }

    fn product(&mut self) -> Result<f64, String> {
        let mut value = self.factor()?;
        loop {
            if self.take('*') {
                value *= self.factor()?;
            } else if self.take('/') {
                let divisor = self.factor()?;
                if divisor == 0.0 {
                    return Err("The roll divides by zero".into());
                }
                value /= divisor;
            } else {
                return Ok(value);
            }
        }
    }

    fn factor(&mut self) -> Result<f64, String> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err("That roll has too many nested brackets or signs".into());
        }
        let value = if self.take('+') {
            self.factor()
        } else if self.take('-') {
            self.factor().map(|value| -value)
        } else if self.take('(') {
            let value = self.sum()?;
            if self.take(')') { Ok(value) } else { Err("A closing bracket is missing".into()) }
        } else {
            self.dice()
        };
        self.depth -= 1;
        value
    }

    /// `3d6`, `d20` or a plain whole number.
    fn dice(&mut self) -> Result<f64, String> {
        self.peek();
        let count = self.digits();
        if !matches!(self.input.get(self.at), Some('d' | 'D')) {
            return count.parse().map_err(|_| NOT_UNDERSTOOD.into());
        }
        self.at += 1;
        let sides = self.digits();
        if sides.is_empty() {
            return Err(NOT_UNDERSTOOD.into());
        }
        let label = format!("{count}d{sides}");
        let count = if count.is_empty() { Some(1) } else { count.parse().ok() };
        let (Some(count @ 1..=100), Ok(sides @ 1..=1000)) = (count, sides.parse::<u64>()) else {
            return Err("Use 1 to 100 dice with 1 to 1000 sides each".into());
        };
        let rolled = (0..count).map(|_: u64| Ok((self.random)(sides)? + 1)).collect::<Result<Vec<u64>, String>>()?;
        let total: u64 = rolled.iter().sum();
        self.rolls.push(if (2..=10).contains(&rolled.len()) {
            let each: Vec<_> = rolled.iter().map(u64::to_string).collect();
            format!("{label}: {} = {total}", each.join(" + "))
        } else {
            format!("{label}: {total}")
        });
        Ok(total as f64)
    }
}

/// The result as text, and what each group of dice showed.
fn evaluate(input: &str, random: Source) -> Result<(String, String), String> {
    if input.chars().count() > MAX_INPUT {
        return Err(format!("A roll can have at most {MAX_INPUT} characters"));
    }
    let mut parser = Parser { input: input.chars().collect(), at: 0, depth: 0, random, rolls: vec![] };
    let value = parser.sum()?;
    if parser.peek().is_some() {
        return Err(NOT_UNDERSTOOD.into());
    }
    if !value.is_finite() {
        return Err("The result is too large".into());
    }
    // Adding zero turns -0 into 0.
    let value = value + 0.0;
    let text = if value.abs() < 1e21 { value.to_string() } else { format!("{value:e}") };
    Ok((text, parser.rolls.join(", ")))
}

fn show(state: &mut Value) -> Value {
    let mut view = View::default();
    let action = view.submit("Roll", "roll", Value::Null);
    let mut fields = vec![
        kit::description("How to Roll", "Write dice as 1d20 and combine them with + - * / and brackets, like 2d6 + 3d4 - 1."),
        ui::node("Form.TextField", json!({"id": FIELD, "title": "Dice Roll", "placeholder": "1d20 + 5"}), vec![]),
    ];
    let history = state["history"].as_array().map(Vec::as_slice).unwrap_or_default();
    if !history.is_empty() {
        let lines: Vec<_> = history.iter().filter_map(Value::as_str).collect();
        fields.push(ui::node("Form.Separator", json!({}), vec![]));
        fields.push(kit::description("History", &lines.join("\n")));
    }
    let root = ui::node("Form", json!({"actionIds": [action]}), fields);
    view.finish(state, "Dice Roll", root)
}

async fn roll(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let input = ui::text(&payload["formValues"], FIELD).trim();
    if input.is_empty() {
        return Err("Enter dice to roll, for example 2d6 + 1".into());
    }
    let (result, dice) = evaluate(input, &mut random::below)?;
    let line = if dice.is_empty() { format!("{input} = {result}") } else { format!("{input} = {result} ({dice})") };
    let mut history = state["history"].as_array().cloned().unwrap_or_default();
    history.insert(0, json!(line));
    history.truncate(HISTORY);
    state["history"] = json!(history);
    let copied = kit::copied(ctx, &result).await;
    let notice = if copied { format!("Rolled {result}, copied") } else { format!("Rolled {result}, but it could not be copied") };
    Ok(kit::with_notice(show(state), &notice, copied))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => Ok(show(state)),
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, _)) if verb == "roll" => roll(ctx, payload, state).await,
            _ => Ok(show(state)),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Dice that always show their highest side.
    fn highest(input: &str) -> Result<(String, String), String> {
        evaluate(input, &mut |sides| Ok(sides - 1))
    }

    #[test]
    fn dice_and_arithmetic() {
        for (input, result) in [
            ("1d20", "20"),
            ("d8", "8"),
            ("2D6 + 3d4 - 1", "23"),
            ("(1d6 + 2) * 3", "24"),
            ("-1d4", "-4"),
            ("7/2", "3.5"),
            ("2 + 3 * 4", "14"),
            ("0 * -5", "0"),
        ] {
            assert_eq!(highest(input).unwrap().0, result, "{input}");
        }
        assert_eq!(highest("2d6+1d20").unwrap().1, "2d6: 6 + 6 = 12, 1d20: 20");
    }

    #[test]
    fn dice_stay_in_range() {
        for _ in 0..500 {
            let value: f64 = evaluate("3d6", &mut random::below).unwrap().0.parse().unwrap();
            assert!((3.0..=18.0).contains(&value));
        }
    }

    #[test]
    fn bad_input_is_an_error() {
        let brackets = "(".repeat(MAX_INPUT);
        let signs = "-".repeat(MAX_INPUT);
        let long = "1".repeat(MAX_INPUT + 1);
        for input in ["", "abc", "1d", "1d6d6", "1 2", "2d6 +", "(1", "101d6", "1d1001", "0d6", "1d0", "1/0", "привет", "🎲", &brackets, &signs, &long] {
            assert!(highest(input).is_err(), "{input}");
        }
    }
}
