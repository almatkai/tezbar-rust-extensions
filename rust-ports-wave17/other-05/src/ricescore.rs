//! RICE Score: reach × impact × confidence ÷ effort, calculated while the user types.
use crate::kit::{self, After, App, Fault, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// The id, the label, and what to enter.
const FIELDS: [(&str, &str, &str); 4] = [
    ("reach", "Reach", "People it affects in a period"),
    ("impact", "Impact", "3 massive, 2 high, 1 medium, 0.5 low, 0.25 minimal"),
    ("confidence", "Confidence", "In percent: 100 high, 80 medium, 50 low"),
    ("effort", "Effort", "Person-months of work"),
];

/// A number with a point or a comma.
fn number(text: &str) -> Option<f64> {
    text.trim().replace(',', ".").parse().ok().filter(|number: &f64| number.is_finite())
}

/// The score with at most two decimals, once all four numbers are there.
fn score(entered: [&str; 4]) -> Option<String> {
    let [reach, impact, confidence, effort] = entered.map(number);
    let score = reach? * impact? * (confidence? / 100.0) / effort?;
    let fixed = format!("{score:.2}");
    let short = fixed.trim_end_matches('0').trim_end_matches('.');
    score.is_finite().then(|| if short == "-0" { "0".into() } else { short.to_owned() })
}

/// A markdown table with centred columns.
fn table(entered: [&str; 4], score: &str) -> String {
    let [reach, impact, confidence, effort] = entered.map(|text| ui::clean_line(text, 100));
    let columns = [("Reach", reach), ("Impact", impact), ("Confidence", confidence), ("Effort", effort), ("RICE score", score.to_owned())];
    let widths = columns.each_ref().map(|(title, value)| title.len().max(value.chars().count()));
    let row = |cells: [String; 5]| format!("| {} |", cells.join(" | "));
    let mut at = widths.iter();
    let mut centre = |text: &str| format!("{text:^width$}", width = at.next().copied().unwrap_or(0));
    let head = row(columns.each_ref().map(|(title, _)| centre(title)));
    let rule = widths.map(|width| format!(":{}:", "-".repeat(width))).join("|");
    let mut at = widths.iter();
    let mut centre = |text: &str| format!("{text:^width$}", width = at.next().copied().unwrap_or(0));
    let body = row(columns.each_ref().map(|(_, value)| centre(value)));
    format!("{head}\n|{rule}|\n{body}")
}

struct Rice;

impl App for Rice {
    fn home(&self, _: &str, _: &Value) -> Value {
        json!({})
    }

    async fn load(&self, _: &ExtensionContext, _: &Value, _: &mut Value) -> Result<(), Fault> {
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let entered = FIELDS.map(|(id, ..)| kit::text(screen, id));
        let mut fields: Vec<Value> = vec![];
        for (id, title, hint) in FIELDS {
            let mut field = kit::field("TextField", id, title, json!(kit::text(screen, id)), json!({"placeholder": hint}));
            kit::live(view, &mut field, id);
            fields.push(field);
        }
        let result = score(entered);
        fields.push(ui::node("Form.Separator", json!({}), vec![]));
        fields.push(kit::describe("RICE Score", result.as_deref().unwrap_or("Enter all four numbers to see the score")));
        let actions = match &result {
            Some(score) => vec![kit::copy(view, "Copy Score", score, "Copied the score"), kit::copy(view, "Copy Markdown Table", &table(entered, score), "Copied the table")],
            None => vec![],
        };
        ("RICE Score".into(), kit::form(fields, actions))
    }

    async fn act(&self, _: &ExtensionContext, verb: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if let Some((id, ..)) = FIELDS.iter().find(|(id, ..)| *id == verb) {
            screen[id] = json!(ui::clean_line(kit::text(&payload["formValues"], "value"), 100));
        }
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Rice, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scores() {
        for (entered, wanted) in [
            (["1000", "2", "80", "4"], Some("400")),
            (["100", "0,25", "50", "3"], Some("4.17")),
            (["1", "1", "100", "0"], None),
            (["0", "1", "100", "0"], None),
            (["10", "1", "", "2"], None),
            (["десять", "1", "50", "2"], None),
            (["-0,001", "1", "100", "1"], Some("0")),
            (["1e400", "1", "1", "1"], None),
        ] {
            assert_eq!(score(entered).as_deref(), wanted, "{entered:?}");
        }
    }

    #[test]
    fn the_table_is_centred() {
        assert_eq!(
            table(["1000", "2", "80", "4"], "400"),
            "| Reach | Impact | Confidence | Effort | RICE score |\n|:-----:|:------:|:----------:|:------:|:----------:|\n| 1000  |   2    |     80     |   4    |    400     |"
        );
    }
}
