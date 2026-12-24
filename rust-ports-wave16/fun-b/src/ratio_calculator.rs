//! Ratio Calculator: solves "1:2 = x:4", compares "1:2 = 2:4" and simplifies "16:9".
use crate::shared::{self, Step};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const TITLE: &str = "Calculate Ratio";
const HELP: &str = "Write 1:2 = x:4 to find x, 1:2 = 2:4 to compare two ratios, or 1920:1080 to simplify one. A slash works too, and so do longer ratios such as 1:2:3 = 2:x:y.";

/// An exact fraction. Everything typed has few digits, so `i128` is enough; what does not fit
/// is an error and never a wrong result.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Fraction {
    top: i128,
    bottom: i128,
}

fn gcd(a: i128, b: i128) -> i128 {
    if b == 0 { a.abs() } else { gcd(b, a % b) }
}

impl Fraction {
    fn new(top: i128, bottom: i128) -> Option<Self> {
        let shared = gcd(top, bottom);
        if bottom == 0 || shared == 0 {
            return None;
        }
        let sign = bottom.signum();
        Some(Self { top: top / shared * sign, bottom: bottom / shared * sign })
    }

    /// "12", "-3.5" or "0,25".
    fn parse(text: &str) -> Option<Self> {
        let (sign, digits) = text.strip_prefix('-').map_or((1, text), |rest| (-1, rest));
        let digits = digits.replace(',', ".");
        let (whole, rest) = digits.split_once('.').unwrap_or((&digits, ""));
        let all = format!("{whole}{rest}");
        if all.is_empty() || all.len() > 15 || !all.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        Self::new(sign * all.parse::<i128>().ok()?, 10i128.checked_pow(rest.len() as u32)?)
    }

    fn times(self, other: Self) -> Option<Self> {
        Self::new(self.top.checked_mul(other.top)?, self.bottom.checked_mul(other.bottom)?)
    }

    fn over(self, other: Self) -> Option<Self> {
        self.times(Self::new(other.bottom, other.top)?)
    }

    /// Up to ten decimals, without zeros at the end.
    fn text(self) -> String {
        if self.bottom == 1 {
            return self.top.to_string();
        }
        let text = format!("{:.10}", self.top as f64 / self.bottom as f64);
        let text = text.trim_end_matches('0').trim_end_matches('.');
        // Too small for ten decimals.
        if matches!(text, "0" | "-0") { format!("{:e}", self.top as f64 / self.bottom as f64) } else { text.to_owned() }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Part {
    Number(Fraction),
    Unknown(String),
}

fn part(text: &str) -> Result<Part, String> {
    let text = text.trim();
    if let Some(number) = Fraction::parse(text) {
        return Ok(Part::Number(number));
    }
    let name = text.chars().count() <= 20 && text.chars().next().is_some_and(char::is_alphabetic) && text.chars().all(|c| c.is_alphanumeric() || c == '_');
    match text {
        "" => Err("A part of the ratio is missing".into()),
        _ if name => Ok(Part::Unknown(text.to_owned())),
        _ if text.bytes().all(|b| b.is_ascii_digit() || b".,-".contains(&b)) => Err(format!("{} is not a number that can be used here", shared::shorten(text, 30))),
        _ => Err(format!("\u{201c}{}\u{201d} is neither a number nor a letter", shared::shorten(text, 30))),
    }
}

fn ratio(text: &str) -> Result<Vec<Part>, String> {
    let parts: Vec<Part> = text.split([':', '/']).map(part).collect::<Result<_, _>>()?;
    match parts.len() {
        1 => Err("Write a ratio such as 1:2".into()),
        2..=20 => Ok(parts),
        _ => Err("A ratio can have up to 20 parts".into()),
    }
}

#[derive(Debug, PartialEq)]
enum Answer {
    Simplified(String),
    Equal(bool),
    /// Name and value of each unknown.
    Solved(Vec<(String, String)>),
}

fn simplify(parts: &[Part]) -> Result<Answer, String> {
    let too_big = "These numbers are too large";
    let numbers: Vec<Fraction> = parts
        .iter()
        .map(|part| match part {
            Part::Number(number) => Ok(*number),
            Part::Unknown(name) => Err(format!("Add = and a second ratio to find {name}")),
        })
        .collect::<Result<_, _>>()?;
    let mut scale = 1i128;
    for number in &numbers {
        scale = (scale / gcd(scale, number.bottom)).checked_mul(number.bottom).ok_or(too_big)?;
    }
    let whole: Vec<i128> =
        numbers.iter().map(|n| n.top.checked_mul(scale / n.bottom).ok_or(too_big)).collect::<Result<_, _>>()?;
    let shared = whole.iter().fold(0, |shared, n| gcd(shared, *n));
    if shared == 0 {
        return Err("A ratio of zeros cannot be simplified".into());
    }
    Ok(Answer::Simplified(whole.iter().map(|n| (n / shared).to_string()).collect::<Vec<_>>().join(":")))
}

/// How many times larger the second ratio is; `None` if two places disagree.
fn scale(first: &[Part], second: &[Part]) -> Result<Option<Fraction>, String> {
    let mut found: Option<Fraction> = None;
    for pair in first.iter().zip(second) {
        let (Part::Number(a), Part::Number(b)) = pair else { continue };
        if a.top == 0 && b.top == 0 {
            continue;
        }
        if a.top == 0 || b.top == 0 {
            return Ok(None);
        }
        let factor = b.over(*a).ok_or("These numbers are too large")?;
        if found.is_some_and(|known| known != factor) {
            return Ok(None);
        }
        found = Some(factor);
    }
    found.map(Some).ok_or_else(|| "Both ratios need a number in the same place".into())
}

fn compare(first: &[Part], second: &[Part]) -> Result<Answer, String> {
    if first.len() != second.len() {
        return Err("Both ratios need the same number of parts".into());
    }
    let unknown = |parts: &[Part]| parts.iter().any(|part| matches!(part, Part::Unknown(_)));
    let factor = scale(first, second)?;
    if !unknown(first) && !unknown(second) {
        return Ok(Answer::Equal(factor.is_some()));
    }
    let factor = factor.ok_or("No value makes these ratios equal")?;
    let mut solved: Vec<(String, String)> = vec![];
    for pair in first.iter().zip(second) {
        let (name, value) = match pair {
            (Part::Number(a), Part::Unknown(name)) => (name, a.times(factor)),
            (Part::Unknown(name), Part::Number(b)) => (name, b.over(factor)),
            (Part::Unknown(_), Part::Unknown(_)) => return Err("The same place is unknown in both ratios".into()),
            _ => continue,
        };
        let value = value.ok_or("These numbers are too large")?.text();
        match solved.iter().find(|(known, _)| known == name) {
            Some((_, known)) if *known != value => return Err(format!("{name} would need two different values")),
            Some(_) => {}
            None => solved.push((name.clone(), value)),
        }
    }
    Ok(Answer::Solved(solved))
}

/// `None` while there is nothing to calculate.
fn calculate(input: &str) -> Option<Result<Answer, String>> {
    let input = input.trim();
    if input.is_empty() {
        return None;
    }
    let sides: Vec<&str> = if input.contains('=') {
        input.split('=').collect()
    } else {
        // "1:2 3:4" is a comparison and "1 : 2" is one ratio.
        let words: Vec<&str> = input.split_whitespace().collect();
        if words.len() == 2 && words.iter().all(|word| word.contains([':', '/']) && !word.starts_with([':', '/']) && !word.ends_with([':', '/'])) {
            words
        } else {
            vec![input]
        }
    };
    Some(match sides.as_slice() {
        [only] => ratio(only).and_then(|parts| simplify(&parts)),
        [first, second] => ratio(first).and_then(|first| compare(&first, &ratio(second)?)),
        _ => Err("Use one = sign".into()),
    })
}

/// Title, note and text to copy of each row.
fn rows(answer: &Answer) -> Vec<(String, &'static str, String)> {
    match answer {
        Answer::Simplified(ratio) => vec![(ratio.clone(), "Simplified", ratio.clone())],
        Answer::Equal(true) => vec![("True".into(), "The ratios are equivalent", "True".into())],
        Answer::Equal(false) => vec![("False".into(), "The ratios are not equivalent", "False".into())],
        Answer::Solved(values) => values.iter().map(|(name, value)| (format!("{name} = {value}"), "", value.clone())).collect(),
    }
}

fn draw(state: &mut Value) -> Value {
    let input = ui::text(&shared::top(state), "q").to_owned();
    let mut view = ui::View::default();
    let answer = match calculate(&input) {
        None => return shared::notice(state, view, "Enter a ratio", HELP, &[]),
        Some(Err(reason)) => return shared::notice(state, view, &reason, HELP, &[]),
        Some(Ok(answer)) => answer,
    };
    let rows = rows(&answer)
        .into_iter()
        .enumerate()
        .map(|(index, (title, note, text))| {
            let actions = [view.action("Copy Result", "copy", text.as_str()), view.action("Paste Result", "paste", text)];
            shared::row(&format!("a{index}"), &title, note, &[], &actions)
        })
        .collect();
    let root = ui::node("List", json!({"searchBarPlaceholder": "Enter your ratio here"}), vec![ui::section("Answer", rows)]);
    shared::finish(state, view, TITLE, root)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match shared::step(ctx, op, payload, state, json!({"q": ""})).await? {
        Step::Done(reply) => Ok(reply),
        _ => Ok(draw(state)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(input: &str) -> String {
        match calculate(input) {
            None => "nothing".into(),
            Some(Err(reason)) => format!("error: {reason}"),
            Some(Ok(answer)) => rows(&answer).into_iter().map(|(title, ..)| title).collect::<Vec<_>>().join(", "),
        }
    }

    #[test]
    fn unknowns_are_found() {
        for (input, expected) in [
            ("1:2 = x:4", "x = 2"),
            ("x:4=1:2", "x = 2"),
            ("16/9 = 1920/h", "h = 1080"),
            ("1:2 3:y", "y = 6"),
            ("1:2:3 = 2:x:y", "x = 4, y = 6"),
            ("a:2:3 = 2:4:b", "a = 1, b = 6"),
            ("3:1 = 1:x", "x = 0.3333333333"),
            ("0.5:1,5 = х:3", "х = 1"),
            ("0:5 = x:10", "x = 0"),
            ("-1:2 = x:4", "x = -2"),
            ("x:x:1 = 2:2:2", "x = 1"),
        ] {
            assert_eq!(shown(input), expected, "{input}");
        }
    }

    #[test]
    fn ratios_are_compared_exactly() {
        for (input, expected) in [
            ("1:2 = 2:4", "True"),
            ("0.1:0.3 = 1:3", "True"),
            ("1:3 = 333333:1000000", "False"),
            ("1:2:3 = 2:4:7", "False"),
            ("0:1 = 0:5", "True"),
            ("0:1 = 1:5", "False"),
        ] {
            assert_eq!(shown(input), expected, "{input}");
        }
    }

    #[test]
    fn ratios_are_simplified() {
        for (input, expected) in [("1920:1080", "16:9"), ("16 / 9", "16:9"), ("0.5:1.25", "2:5"), ("6:9:12", "2:3:4"), ("0:4", "0:1"), ("999999999999999:3", "333333333333333:1")] {
            assert_eq!(shown(input), expected, "{input}");
        }
    }

    #[test]
    fn unfinished_and_wrong_input_is_explained() {
        assert_eq!(shown("  "), "nothing");
        for input in ["1", "1:", "1:2 =", "1:2 = x", "1:2 = x:y", "x:2 = y:4", "x:2", "1:2 = 1:2:3", "a = b = c", "0:0", "1:2:x = 1:3:4", "x:x:1 = 2:3:2", "🍎:2", "1:2 = 1x:4", "1234567890123456789:2", "::::", "="] {
            assert!(shown(input).starts_with("error: "), "{input} gave {}", shown(input));
        }
        let long = "9:".repeat(5000);
        assert!(shown(&long).starts_with("error: "));
    }

    #[test]
    fn very_small_values_are_not_zero() {
        assert_eq!(shown("1000000000000:1 = 1:x"), "x = 1e-12");
    }
}
