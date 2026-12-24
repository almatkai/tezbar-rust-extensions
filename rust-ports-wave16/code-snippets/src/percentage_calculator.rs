//! Percentage Calculator: everything that can be said about two numbers in percent.
use crate::shared;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

struct Row {
    title: String,
    value: String,
    about: String,
}

/// Accepts `12.5`, `12,5`, `1,234.5`, `1 000`, `1e3` and `15%`.
fn number(raw: &str) -> Option<f64> {
    let text: String = raw.trim().trim_end_matches('%').chars().filter(|c| !c.is_whitespace() && *c != '_').collect();
    let digits = text.trim_start_matches(['-', '+']);
    if !digits.starts_with(|c: char| c.is_ascii_digit() || c == '.' || c == ',') {
        return None; // Rust would also read "inf" and "nan"
    }
    let whole = digits.split('.').next().unwrap_or_default();
    let mut groups = whole.split(',');
    let first = groups.next().is_some_and(|g| (1..=3).contains(&g.len()) && g != "0");
    let rest: Vec<_> = groups.collect();
    let thousands = first && !rest.is_empty() && rest.iter().all(|g| g.len() == 3);
    let text = if thousands { text.replace(',', "") } else { text.replacen(',', ".", 1) };
    text.parse().ok().filter(|n: &f64| n.is_finite())
}

/// Two decimals; a tie is rounded away from zero, as on paper.
fn fixed(value: f64) -> String {
    let tie = (value * 8.0).fract() == 0.0 && (value * 4.0).fract() != 0.0;
    let value = if tie { value.signum() * value.abs().next_up() } else { value };
    let text = format!("{value:.2}");
    if text == "-0.00" { "0.00".into() } else { text }
}

fn percent(value: f64) -> String {
    if value.is_finite() { format!("{}%", fixed(value)) } else { "Not defined (division by zero)".into() }
}

fn change(from: f64, to: f64) -> Row {
    let change = (to - from) / from * 100.0;
    let value = if change.is_finite() {
        format!("{} {}", percent(change.abs()), if change >= 0.0 { "increase" } else { "decrease" })
    } else {
        percent(change)
    };
    Row { title: format!("From {from} to {to}"), value, about: "Percentage Change".into() }
}

fn calculate(a: f64, b: f64) -> Vec<Row> {
    let part = |x: f64, y: f64| Row { title: format!("{x}% of {y}"), value: fixed(x / 100.0 * y), about: "Basic Percentage".into() };
    let ratio = |x: f64, y: f64| Row { title: format!("{x} is what % of {y}"), value: percent(x / y * 100.0), about: "Percentage Ratio".into() };
    let difference = Row {
        title: "Percentage Difference".into(),
        value: percent(((a - b) / ((a + b) / 2.0)).abs() * 100.0),
        about: format!("Between {a} and {b}"),
    };
    vec![part(a, b), part(b, a), ratio(a, b), ratio(b, a), difference, change(a, b), change(b, a)]
}

fn show(state: &mut Value, arguments: &Value) -> Value {
    let read = |name| number(ui::text(arguments, name));
    let mut view = View::default();
    let props = json!({"navigationTitle": "Percentage Calculator", "searchBarPlaceholder": "Search results"});
    let (Some(a), Some(b)) = (read("value1"), read("value2")) else {
        let why = "Open the command again and enter two numbers, such as 15 and 240.";
        let root = ui::node("List", props, vec![ui::empty("List.EmptyView", "Two numbers are needed", why, &[])]);
        return shared::finish(view, state, "Percentage Calculator", root);
    };
    let results = calculate(a, b);
    let line = |row: &Row| format!("{}: {}", row.title, row.value);
    let all = results.iter().map(line).collect::<Vec<_>>().join("\n");
    let copy_all = view.action("Copy All Results", "copy", all);
    let rows = results.iter().enumerate().map(|(at, row)| {
        let actions = vec![
            view.action("Copy Result", "copy", row.value.as_str()),
            view.action("Copy Full Text", "copy", line(row)),
            copy_all.clone(),
        ];
        ui::list_item(&at.to_string(), &row.title, &row.about, Some(&row.value), actions)
    });
    let root = ui::node("List", props, rows.collect());
    shared::finish(view, state, "Percentage Calculator", root)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => Ok(show(state, &payload["argumentValues"])),
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((_, text)) => ui::copy_text(ctx, text.as_str().unwrap_or_default(), "Copied to the clipboard").await,
            None => Ok(show(state, &payload["argumentValues"])),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_read_as_people_write_them() {
        for (text, value) in [("12.5", 12.5), (" 15 % ", 15.0), ("12,5", 12.5), ("1,234", 1234.0), ("1,234,567.5", 1_234_567.5), ("0,125", 0.125), ("1 000", 1000.0), ("-3", -3.0), ("1e3", 1000.0), (".5", 0.5)] {
            assert_eq!(number(text), Some(value), "{text}");
        }
        for text in ["", "abc", "5 apples", "👋", "inf", "NaN", "1,2,3", "%", "1e999", "--"] {
            assert_eq!(number(text), None, "{text}");
        }
    }

    #[test]
    fn results_cover_both_directions() {
        let values: Vec<_> = calculate(50.0, 200.0).into_iter().map(|row| (row.title, row.value)).collect();
        let expected = [
            ("50% of 200", "100.00"),
            ("200% of 50", "100.00"),
            ("50 is what % of 200", "25.00%"),
            ("200 is what % of 50", "400.00%"),
            ("Percentage Difference", "120.00%"),
            ("From 50 to 200", "300.00% increase"),
            ("From 200 to 50", "75.00% decrease"),
        ];
        assert_eq!(values, expected.map(|(a, b)| (a.to_owned(), b.to_owned())));
        assert!(calculate(1.0, 0.0)[2].value.starts_with("Not defined"));
        assert!(calculate(0.0, 1.0)[5].value.starts_with("Not defined"));
    }

    #[test]
    fn ties_round_away_from_zero() {
        for (value, text) in [(0.125, "0.13"), (-0.125, "-0.13"), (0.375, "0.38"), (2.0, "2.00"), (1.005, "1.00"), (-0.001, "0.00"), (0.25, "0.25")] {
            assert_eq!(fixed(value), text);
        }
    }
}
