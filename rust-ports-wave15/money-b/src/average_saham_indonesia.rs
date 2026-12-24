//! Average Saham Indonesia: the average price of an IDX position after buying more lots.
//! All arithmetic is on whole numbers, so no rounding happens before the result is shown.
use crate::kit::{self, ACT, RUN};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const TITLE: &str = "Average Saham Indonesia";
const SHARES_PER_LOT: u128 = 100;
/// Prices are counted in millionths of a rupiah.
const UNIT: u128 = 1_000_000;
const DECIMALS: usize = 6;
/// Id, title, example.
const FIELDS: [(&str, &str, &str); 4] = [
    ("oldPrice", "Harga Lama", "106,97"),
    ("oldLot", "Lot Lama", "15"),
    ("newPrice", "Harga Baru", "80"),
    ("newLot", "Lot Baru", "10"),
];

#[derive(Debug, PartialEq)]
struct Outcome {
    lots: u128,
    /// In millionths of a rupiah.
    invested: u128,
    needed: u128,
    /// In hundredths of a rupiah.
    average: u128,
}

fn digits(text: &str) -> bool {
    text.bytes().all(|b| b.is_ascii_digit())
}

/// Removes the dots between groups of three digits, or gives up when they are misplaced.
fn ungroup(text: &str) -> Option<String> {
    let mut groups = text.split('.');
    let first = groups.next()?;
    let rest: Vec<&str> = groups.collect();
    let good = rest.is_empty() || (1..=3).contains(&first.len()) && rest.iter().all(|g| g.len() == 3);
    good.then(|| format!("{first}{}", rest.concat()))
}

/// Reads `9.500`, `9.500,25`, `106,97` and `106.97` as millionths. One dot followed by exactly
/// three digits groups thousands, as Indonesians write it, unless nothing but zero is before it.
fn parse(text: &str) -> Option<u128> {
    let text = text.trim();
    let decimal_dot = |whole: &str, fraction: &str| {
        !fraction.contains('.') && (fraction.len() != 3 || matches!(whole, "" | "0"))
    };
    let (whole, fraction) = match (text.split_once(','), text.split_once('.')) {
        (Some((whole, fraction)), _) => (ungroup(whole)?, fraction),
        (None, Some((whole, fraction))) if decimal_dot(whole, fraction) => (whole.to_owned(), fraction),
        _ => (ungroup(text)?, ""),
    };
    let fraction = fraction.trim_end_matches('0');
    let fits = whole.len() <= 12 && fraction.len() <= DECIMALS && whole.len() + fraction.len() > 0;
    if !fits || !digits(&whole) || !digits(fraction) {
        return None;
    }
    format!("{whole}{fraction:0<DECIMALS$}").parse().ok()
}

fn rounded(value: u128, by: u128) -> u128 {
    (value + by / 2) / by
}

fn evaluate(values: &Value) -> Result<Outcome, String> {
    if FIELDS.iter().any(|(id, ..)| ui::text(values, id).trim().is_empty()) {
        return Err("Fill in all four fields to see the result".into());
    }
    let read = |index: usize| {
        let (id, title, example) = FIELDS[index];
        parse(ui::text(values, id))
            .filter(|n| *n > 0)
            .ok_or_else(|| format!("{title} must be a number above zero, such as {example}"))
    };
    let lots = |index: usize| {
        let value = read(index)?;
        if value % UNIT != 0 {
            return Err(format!("{} must be a whole number of lots", FIELDS[index].1));
        }
        Ok(value / UNIT)
    };
    let (old_price, old_lots, new_price, new_lots) = (read(0)?, lots(1)?, read(2)?, lots(3)?);
    // At most 10^18 * 10^12 * 100 for each side, far below the limit of 128 bits.
    let needed = new_price * new_lots * SHARES_PER_LOT;
    let invested = old_price * old_lots * SHARES_PER_LOT + needed;
    let lots = old_lots + new_lots;
    Ok(Outcome { lots, invested, needed, average: rounded(invested, lots * SHARES_PER_LOT * (UNIT / 100)) })
}

fn rupiah(millionths: u128) -> String {
    format!("Rp{}", kit::group(&rounded(millionths, UNIT).to_string(), '.'))
}

fn price(hundredths: u128) -> String {
    let whole = kit::group(&(hundredths / 100).to_string(), '.');
    match format!("{:02}", hundredths % 100).trim_end_matches('0') {
        "" => format!("Rp{whole}"),
        fraction => format!("Rp{whole},{fraction}"),
    }
}

/// `clear` empties the fields; otherwise they keep what the user is typing.
fn form(state: &mut Value, clear: bool) -> Value {
    let mut view = View::default();
    let outcome = evaluate(&state["values"]);
    let mut actions = vec![view.submit("Calculate", "calculate", Value::Null)];
    if outcome.is_ok() {
        actions.push(view.submit("Copy Average Price", "copy", Value::Null));
    }
    actions.push(view.action("Clear", "clear", Value::Null));
    let mut fields: Vec<Value> = FIELDS
        .iter()
        .map(|(id, title, example)| {
            let changed = kit::fixed(&mut view, &format!("typed-{id}"), "typed", *id);
            let mut props = json!({"id": id, "title": title, "placeholder": example, "actionId": changed});
            if clear {
                props["value"] = json!("");
            }
            ui::node("Form.TextField", props, vec![])
        })
        .collect();
    fields.push(ui::node("Form.Separator", json!({}), vec![]));
    let mut line = |title: &str, text: String| {
        fields.push(ui::node("Form.Description", json!({"title": title, "text": text}), vec![]));
    };
    match outcome {
        Ok(result) => {
            line("Average Price", price(result.average));
            line("Total Lot", format!("{} lot", kit::group(&result.lots.to_string(), '.')));
            line("Total Modal", rupiah(result.invested));
            line("Needed Now", rupiah(result.needed));
        }
        Err(reason) => line("Result", reason),
    }
    let root = ui::node("Form", json!({"navigationTitle": TITLE, "actionIds": actions}), fields);
    kit::finish(view, state, TITLE, root)
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        RUN => {
            *state = json!({"values": {}});
            Ok(form(state, true))
        }
        ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            match verb.as_str() {
                "typed" => {
                    let id = data.as_str().unwrap_or_default();
                    state["values"][id] = json!(ui::bounded(kit::field(payload, "value"), 200));
                }
                "clear" => {
                    state["values"] = json!({});
                    return Ok(form(state, true));
                }
                "calculate" | "copy" => {
                    for (id, ..) in FIELDS {
                        state["values"][id] = json!(ui::bounded(kit::field(payload, id), 200));
                    }
                    if verb == "copy" {
                        let average = evaluate(&state["values"])?.average;
                        return ui::copy_text(ctx, &price(average), "Average price copied").await;
                    }
                }
                _ => {}
            }
            Ok(form(state, false))
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(all: [&str; 4]) -> Value {
        json!({"oldPrice": all[0], "oldLot": all[1], "newPrice": all[2], "newLot": all[3]})
    }

    #[test]
    fn indonesian_and_plain_numbers_are_read() {
        for (text, expected) in [
            ("9.500", 9_500_000_000),
            ("106,97", 106_970_000),
            ("106.97", 106_970_000),
            (" 80 ", 80_000_000),
            ("1.234.567", 1_234_567_000_000),
            ("9.500,25", 9_500_250_000),
            ("9500,5", 9_500_500_000),
            ("0.125", 125_000),
            ("0", 0),
            ("10,0", 10_000_000),
        ] {
            assert_eq!(parse(text), Some(expected), "{text}");
        }
        let long = "9".repeat(10_000);
        for bad in
            ["", ".", ",", "abc", "1,2,3", "1.23.45", "9.25,5", "-5", "1e5", "٣", "десять", "🙂", "1,1234567", &long]
        {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_average_weighs_both_purchases() {
        let result = evaluate(&values(["106,97", "15", "80", "10"])).unwrap();
        // (106.97 * 1500 + 80 * 1000) / 2500
        assert_eq!((result.lots, price(result.average)), (25, "Rp96,18".into()));
        assert_eq!((rupiah(result.invested), rupiah(result.needed)), ("Rp240.455".into(), "Rp80.000".into()));
    }

    #[test]
    fn halves_round_up_and_whole_prices_have_no_decimals() {
        assert_eq!(price(evaluate(&values(["100", "1", "100", "1"])).unwrap().average), "Rp100");
        // 100.005 is exactly between two hundredths.
        assert_eq!(price(evaluate(&values(["100", "1", "100,01", "1"])).unwrap().average), "Rp100,01");
        assert_eq!(price(925_025), "Rp9.250,25");
        assert_eq!(price(10_050), "Rp100,5");
    }

    #[test]
    fn the_largest_input_does_not_overflow() {
        let big = "9".repeat(12);
        let most = format!("{big},999999");
        let result = evaluate(&values([&most, &big, &most, &big])).unwrap();
        assert_eq!(result.average, 100_000_000_000_000);
    }

    #[test]
    fn problems_name_the_field() {
        let error = |all| evaluate(&values(all)).unwrap_err();
        assert!(error(["1", "1", "1", " "]).contains("all four"));
        assert!(error(["0", "1", "1", "1"]).starts_with("Harga Lama"));
        assert!(error(["1", "1,5", "1", "1"]).contains("whole number"));
        assert!(error(["1", "1", "1", "x"]).starts_with("Lot Baru"));
    }
}
