//! VAT Calculator: adds VAT to an amount or takes it out. The amount may be a calculation.
use crate::kit;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const LIMIT: usize = 500;
/// Brackets within brackets, so that a hostile text cannot exhaust the stack.
const DEPTH: usize = 40;

struct Sum<'a> {
    text: &'a [char],
    at: usize,
    depth: usize,
}

impl Sum<'_> {
    fn next(&mut self) -> char {
        while self.text.get(self.at).is_some_and(|c| c.is_whitespace()) {
            self.at += 1;
        }
        self.text.get(self.at).copied().unwrap_or('\0')
    }

    fn take(&mut self, wanted: char) -> bool {
        let found = self.next() == wanted;
        self.at += usize::from(found);
        found
    }

    fn terms(&mut self) -> Option<f64> {
        let mut value = self.factors()?;
        loop {
            if self.take('+') {
                value += self.factors()?;
            } else if self.take('-') || self.take('−') {
                value -= self.factors()?;
            } else {
                return Some(value);
            }
        }
    }

    fn factors(&mut self) -> Option<f64> {
        let mut value = self.signed()?;
        loop {
            if self.take('*') || self.take('×') {
                value *= self.signed()?;
            } else if self.take('/') || self.take('÷') {
                value /= self.signed()?;
            } else if self.take('%') {
                value %= self.signed()?;
            } else {
                return Some(value);
            }
        }
    }

    fn signed(&mut self) -> Option<f64> {
        self.depth += 1;
        if self.depth > DEPTH {
            return None;
        }
        let value = if self.take('-') || self.take('−') {
            -self.signed()?
        } else if self.take('+') {
            self.signed()?
        } else {
            self.power()?
        };
        self.depth -= 1;
        Some(value)
    }

    fn power(&mut self) -> Option<f64> {
        let base = if self.take('(') {
            let inner = self.terms()?;
            self.take(')').then_some(inner)?
        } else {
            self.number()?
        };
        self.next();
        if self.text.get(self.at..self.at + 2) == Some(&['*', '*']) {
            self.at += 2;
            return Some(base.powf(self.signed()?));
        }
        Some(base)
    }

    fn number(&mut self) -> Option<f64> {
        self.next();
        let start = self.at;
        while self.text.get(self.at).is_some_and(|c| c.is_ascii_digit() || matches!(c, '.' | ',')) {
            self.at += 1;
        }
        amount(&self.text.get(start..self.at)?.iter().collect::<String>())
    }
}

/// "1,234.5", "1234,5" and "1.234,5". A single comma before exactly three digits groups them.
fn amount(text: &str) -> Option<f64> {
    let grouped = |text: &str, mark: char| {
        let mut parts = text.split(mark);
        parts.next().is_some_and(|first| (1..=3).contains(&first.len())) && parts.all(|part| part.len() == 3)
    };
    let plain = match (text.find('.'), text.find(',')) {
        (_, None) => text.to_owned(),
        (Some(dot), Some(comma)) if dot < comma => {
            let (whole, rest) = text.split_once(',')?;
            grouped(whole, '.').then(|| format!("{}.{rest}", whole.replace('.', "")))?
        }
        (Some(dot), Some(_)) => {
            let (whole, rest) = text.split_at_checked(dot)?;
            grouped(whole, ',').then(|| format!("{}{rest}", whole.replace(',', "")))?
        }
        (None, Some(_)) if grouped(text, ',') && !text.starts_with("0,") => text.replace(',', ""),
        (None, Some(_)) => text.replacen(',', ".", 1),
    };
    let digits = plain.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    plain.parse().ok().filter(|_| digits)
}

fn calculate(text: &str) -> Result<f64, String> {
    let characters: Vec<char> = text.trim().chars().take(LIMIT + 1).collect();
    if characters.is_empty() {
        return Err("Enter an amount".into());
    }
    if characters.len() > LIMIT {
        return Err("This calculation is too long".into());
    }
    let mut sum = Sum { text: &characters, at: 0, depth: 0 };
    let value = sum.terms();
    let value = value.filter(|_| sum.next() == '\0').ok_or("This is not a number or a calculation")?;
    if !value.is_finite() || value.abs() >= 1e15 {
        return Err("The result is not a usable amount".into());
    }
    Ok(value)
}

fn rate(preferences: &Value) -> Result<f64, String> {
    let text = ui::text(preferences, "vat").replace('%', "").trim().replace(',', ".");
    let rate = text.parse::<f64>().ok().filter(|rate| rate.is_finite() && (0.0..=1000.0).contains(rate));
    rate.ok_or_else(|| "The VAT percentage in the settings is not a number from 0 to 1000".into())
}

/// Two decimals, with a half rounded away from zero. Binary fractions such as 1.005 lie just
/// below the number that was typed, so a tiny part is added first.
fn money(value: f64) -> String {
    let cents = (value.abs() * 100.0 * (1.0 + 1e-12)).round() / 100.0;
    format!("{}{cents:.2}", if value < 0.0 && cents > 0.0 { "-" } else { "" })
}

fn gross(value: f64, rate: f64) -> String {
    money(value * (1.0 + rate / 100.0))
}

fn net(value: f64, rate: f64) -> String {
    money(value / (1.0 + rate / 100.0))
}

fn list(state: &mut Value, preferences: &Value, text: &str) -> Value {
    let rate = match rate(preferences) {
        Ok(rate) => rate,
        Err(error) => return kit::problem(View::default(), state, "Check the VAT percentage", &error, true),
    };
    let mut view = View::default();
    let children = match calculate(text) {
        Ok(value) => {
            let rows = [
                ("gross", format!("With {rate}% VAT added"), gross(value, rate)),
                ("vat", format!("{rate}% VAT of the amount"), money(value * rate / 100.0)),
                ("net", format!("Without the {rate}% VAT it contains"), net(value, rate)),
            ];
            let titles = ["Gross Value", "VAT", "Net Price"];
            let rows = rows.into_iter().zip(titles).map(|((id, note, result), title)| {
                let actions = vec![
                    view.action("Copy to Clipboard", "copy", result.as_str()),
                    view.action("Paste to Active App", "paste", result.as_str()),
                ];
                ui::list_item(id, &format!("{title}: {result}"), &note, None, actions)
            });
            vec![ui::section("Results", rows.collect())]
        }
        Err(_) if text.trim().is_empty() => {
            vec![ui::empty("List.EmptyView", "Enter an amount", "A calculation such as 3*19.99 works too.", &[])]
        }
        Err(error) => vec![ui::empty("List.EmptyView", &error, "Use numbers, + - * / % ** and brackets.", &[])],
    };
    let root = json!({
        "searchBarPlaceholder": "Amount or calculation",
        "__hasServerSearch": true,
        "filtering": false,
    });
    view.finish(state, "Calculate VAT", ui::node("List", root, children))
}

async fn quick(ctx: &ExtensionContext, command: &str, payload: &Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let rate = rate(preferences)?;
    let value = calculate(ui::text(&payload["argumentValues"], "number"))?;
    let result = if command == "noviewnet" { net(value, rate) } else { gross(value, rate) };
    if preferences["autopaste"] == true {
        kit::paste(ctx, &result).await?;
        return Ok(sdk::no_view(&format!("Pasted {result}")));
    }
    ui::checked(sdk::copy(ctx, &result).await?, "Tezbar could not write to the clipboard")?;
    Ok(sdk::no_view(&format!("Copied {result}")))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command != "vat" {
        return if op == "extension:run-command" { quick(ctx, command, payload).await } else { Ok(sdk::unchanged()) };
    }
    match op {
        "extension:run-command" | "extension:search-text-changed" => {
            state["text"] = json!(ui::text(payload, "searchText"));
        }
        "extension:invoke-action" => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            let text = data.as_str().unwrap_or_default();
            match verb.as_str() {
                "copy" => return ui::copy_text(ctx, text, &format!("Copied {text}")).await,
                "paste" => {
                    kit::paste(ctx, text).await?;
                    return Ok(ui::hud(&format!("Pasted {text}")));
                }
                "settings" => return kit::open_settings(ctx).await,
                _ => {}
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    let text = ui::text(state, "text").to_owned();
    Ok(list(state, &payload["preferences"], &text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calculations() {
        for (text, expected) in [
            ("100", 100.0), ("1 + 2 * 3", 7.0), ("(1+2)*3", 9.0), ("-5 + 2", -3.0), ("2 ** 3 ** 2", 512.0), ("10 % 4", 2.0),
            ("1,234.50", 1234.5), ("1.234,50", 1234.5), ("12,5", 12.5), ("1,234", 1234.0), ("0,125", 0.125), (".5", 0.5),
            ("3 × 4 ÷ 2", 6.0), ("2*-3", -6.0), ("1,234,567", 1_234_567.0), ("2**-1", 0.5),
        ] {
            assert_eq!(calculate(text), Ok(expected), "{text}");
        }
        let nested = "(".repeat(5000);
        for bad in ["", " ", "abc", "1/0", "1 +", "(1", "1)", "1 2", "1..2", "сто", "😀", "1e5", "9**999", "1,2,3", ".", &nested] {
            assert!(calculate(bad).is_err(), "{bad}");
        }
        assert!(calculate(&"-".repeat(400)).is_err());
    }

    #[test]
    fn vat_is_added_and_taken_out() {
        assert_eq!((gross(100.0, 16.0), net(116.0, 16.0)), ("116.00".into(), "100.00".into()));
        assert_eq!((gross(19.99, 19.0), net(19.99, 7.5)), ("23.79".into(), "18.60".into()));
        assert_eq!([money(1.005), money(-2.5), money(-0.001), money(0.0)], ["1.01", "-2.50", "0.00", "0.00"]);
    }

    #[test]
    fn the_rate_has_to_be_a_number() {
        let rate = |text: &str| rate(&json!({"vat": text}));
        assert_eq!([rate("16"), rate("19 %"), rate("7,5")], [Ok(16.0), Ok(19.0), Ok(7.5)]);
        for bad in ["", "abc", "-100", "NaN", "inf", "1e9"] {
            assert!(rate(bad).is_err(), "{bad}");
        }
    }
}
