//! Risk Reward Calculator: position size and ratio from entry, stop-loss, take-profit and risk.
use crate::{
    kit::{self, text, After, App, Fault, View},
    number::{parse_float, round, write},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const FIELDS: [(&str, &str, &str); 4] = [
    ("entryPriceField", "Entry Price", "Price at which you open the position"),
    ("slPriceField", "Stop-Loss Price", "Price at which you accept the loss"),
    ("tpPriceField", "Take-Profit Price", "Price at which you take the profit"),
    ("riskAmountField", "Risk Amount", "What you lose when the price reaches the stop-loss"),
];

/// The number in a field. One comma is a decimal mark; where commas could also mean thousands the
/// text is refused, because a wrong guess would change the size of the position.
fn number(typed: &str) -> Result<f64, &'static str> {
    let typed = typed.trim();
    let commas = typed.matches(',').count();
    if commas > 1 || (commas == 1 && typed.contains('.')) {
        return Err("Write the number without separators between thousands");
    }
    let value = parse_float(&typed.replace(',', "."));
    if value.is_nan() && !typed.is_empty() { Err("Enter a number") } else { Ok(value) }
}

/// Position size and ratio; both are 0 until every field holds a number.
fn calculate([entry, stop, target, risk]: [f64; 4]) -> (f64, f64) {
    if [entry, stop, target, risk].iter().any(|value| value.is_nan()) {
        return (0.0, 0.0);
    }
    (round((risk / (entry - stop)).abs(), 3), round((target - entry) / (entry - stop), 2))
}

fn values(screen: &Value) -> [f64; 4] {
    FIELDS.map(|(id, ..)| number(text(&screen["typed"], id)).unwrap_or(f64::NAN))
}

struct Calculator;

impl App for Calculator {
    fn home(&self, _: &str, _: &Value) -> Value {
        json!({"typed": {}})
    }

    async fn load(&self, _: &ExtensionContext, _: &Value, _: &mut Value) -> Result<(), Fault> {
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let values = values(screen);
        let (size, ratio) = calculate(values);
        let mut fields: Vec<Value> = FIELDS
            .iter()
            .map(|(id, title, hint)| {
                let mut extra = json!({"placeholder": hint, "actionId": view.callback("typed", *id)});
                if let Err(problem) = number(text(&screen["typed"], id)) {
                    extra["error"] = json!(problem);
                }
                kit::field("TextField", id, title, &Value::Null, extra)
            })
            .collect();
        fields.push(ui::node("Form.Separator", json!({}), vec![]));
        fields.push(kit::field("TextField", "positionSize", "Position Size", &Value::Null, json!({"value": write(size)})));
        fields.push(kit::field("TextField", "riskRewardRatio", "Risk-Reward Ratio", &Value::Null, json!({"value": write(ratio)})));
        let [entry, stop, ..] = values;
        let note = if entry == stop {
            "Entry and stop-loss are the same price, so there is no distance to divide the risk by."
        } else {
            "A comma counts as the decimal mark: 1,5 is 1.5. The results change while you type."
        };
        fields.push(ui::node("Form.Description", json!({"title": "", "text": note}), vec![]));
        let ids = [
            view.action("Copy Position Size", "result", "size"),
            view.action("Copy Risk-Reward Ratio", "result", "ratio"),
        ];
        ("Risk Reward Calculator".into(), ui::node("Form", json!({"actionIds": ids}), fields))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let field = data.as_str().unwrap_or_default();
        let mut typed = screen["typed"].as_object().cloned().unwrap_or_default();
        if verb == "typed" {
            typed.insert(field.into(), json!(ui::bounded(kit::chosen(payload), 400)));
            screen["typed"] = Value::Object(typed);
            return Ok(After::Redraw);
        }
        // The last letters may arrive with the action itself.
        for (id, ..) in FIELDS {
            if let Some(value) = payload["formValues"][id].as_str() {
                typed.insert(id.into(), json!(ui::bounded(value, 400)));
            }
        }
        screen["typed"] = Value::Object(typed);
        let (size, ratio) = calculate(values(screen));
        let (result, said) = if field == "ratio" { (ratio, "Risk-Reward Ratio Copied") } else { (size, "Position Size Copied") };
        kit::copy_text(ctx, &write(result)).await?;
        Ok(After::Said(said.into()))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Calculator, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn results(typed: [&str; 4]) -> (String, String) {
        let (size, ratio) = calculate(typed.map(|raw| number(raw).unwrap_or(f64::NAN)));
        (write(size), write(ratio))
    }

    /// The expected results were printed by the original's formula in Node.js.
    #[test]
    fn results_equal_the_original() {
        for (typed, size, ratio) in [
            (["100", "95", "115", "50"], "10", "3"),
            // Short positions: the stop-loss is above the entry.
            (["100", "105", "85", "50"], "10", "3"),
            (["0.1", "0.3", "0.7", "1"], "5", "-3"),
            (["1.2345", "1.2300", "1.2500", "100"], "22222.222", "3.44"),
            (["64250.5", "63999.25", "66000", "250"], "0.995", "6.96"),
            (["3", "2.2", "3.1", "0.7"], "0.875", "0.13"),
            (["1", "0.9", "1.0125", "0.00005"], "0.001", "0.12"),
            (["1e10", "1", "1e12", "3"], "0", "99"),
            (["100", "95", "90", "50"], "10", "-2"),
            (["100", "95", "115", "-50"], "10", "3"),
            (["100", "99.99999999", "101", "1e15"], "1.000000627802759e+23", "100000062.78"),
            // No distance between entry and stop-loss.
            (["10", "10", "12", "5"], "Infinity", "Infinity"),
            (["10", "10", "8", "5"], "Infinity", "-Infinity"),
            (["10", "10", "10", "0"], "NaN", "NaN"),
            (["100", "95", "", "50"], "0", "0"),
            (["100", "95", "abc", "50"], "0", "0"),
        ] {
            assert_eq!(results(typed), (size.into(), ratio.into()), "{typed:?}");
        }
    }

    #[test]
    fn one_comma_is_a_decimal_mark() {
        assert_eq!(results(["1,5", "1,25", "2", "10"]), ("40".into(), "2".into()));
        assert_eq!(results(["1,5", "1,25", "2", "10"]), results(["1.5", "1.25", "2", "10"]));
        for unclear in ["1,234.56", "1.234,56", "1,234,567", "abc", "👋", ","] {
            assert!(number(unclear).is_err(), "{unclear}");
        }
        assert!(number("").is_ok_and(f64::is_nan) && number(" 12abc ") == Ok(12.0));
    }
}
