//! How many shares to buy so that a stop loss costs no more than planned. All sums are exact
//! decimals; the original counts in binary fractions and is sometimes one share short.
use crate::kit::{self, note, text, After, App, Fault, Page, Row, View};
use rust_decimal::{Decimal, RoundingStrategy::{MidpointAwayFromZero, ToZero}};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

const FIXED_PRICE: &str = "Fixed Price";
const RATIO: &str = "RRR-Based";
const PERCENT: &str = "% SL/Target";
const FIXED_RISK: &str = "Fixed Risk";
const MODES: [&str; 4] = [FIXED_PRICE, RATIO, PERCENT, FIXED_RISK];

/// Id, title, example and explanation of the fields below the entry price.
const FIELDS: [(&str, &str, &str, &str); 6] = [
    ("slPrice", "Stop Loss Price", "98.00", "The price at which you give the trade up."),
    ("targetPrice", "Target Price", "105.00", "The price at which you take the profit."),
    ("slPercent", "Stop Loss %", "2.0", "How far below the entry price the stop loss is."),
    ("targetPercent", "Target %", "4.0", "How far above the entry price the target is."),
    ("fixedRiskAmt", "Fixed Risk Amount", "2000", "The amount of money to risk on this trade."),
    ("rrr", "Reward/Risk Ratio (RRR)", "2.0", "How many times the risk the reward should be. It gives the target price."),
];

fn fields_of(mode: &str) -> &'static [&'static str] {
    match mode {
        RATIO => &["slPrice", "rrr"],
        PERCENT => &["slPercent", "targetPercent"],
        FIXED_RISK => &["slPrice", "fixedRiskAmt", "rrr"],
        _ => &["slPrice", "targetPrice"],
    }
}

/// A plain number, small enough that every sum stays exact.
fn number(raw: &str) -> Option<Decimal> {
    let raw = raw.trim();
    let plain = raw.len() <= 40 && raw.chars().all(|c| c.is_ascii_digit() || "+-.".contains(c));
    raw.parse::<Decimal>().ok().filter(|n| plain && n.abs() < Decimal::from(1_000_000_000_000_i64) && n.normalize().scale() <= 8)
}

fn positive(raw: &str) -> Result<Decimal, String> {
    if raw.trim().is_empty() {
        return Err("Required".into());
    }
    match number(raw) {
        None if raw.trim().parse::<f64>().is_ok_and(f64::is_finite) => Err("Use fewer digits: below a trillion, at most 8 decimals".into()),
        None => Err("Must be a number".into()),
        Some(n) if n.is_zero() => Err("Cannot be zero".into()),
        Some(n) if n.is_sign_negative() => Err("Cannot be negative".into()),
        Some(n) => Ok(n),
    }
}

#[derive(Debug, PartialEq)]
struct Position {
    capital: Decimal,
    risk: Decimal,
    entry: Decimal,
    stop: Decimal,
    target: Decimal,
    risk_per_share: Decimal,
    quantity: Decimal,
    investment: Decimal,
    reward: Decimal,
    ratio: Decimal,
    stop_percent: Decimal,
    target_percent: Decimal,
    exposure: Decimal,
}

struct Trade {
    capital: Decimal,
    entry: Decimal,
    stop: Decimal,
    target: Decimal,
    risk: Decimal,
}

impl Trade {
    /// `None` when a result has more digits than can be counted with.
    fn position(&self) -> Option<Position> {
        let hundred = Decimal::ONE_HUNDRED;
        let Trade { capital, entry, stop, target, risk } = *self;
        let (per_share, gain) = (entry.checked_sub(stop)?, target.checked_sub(entry)?);
        // Multiplying first leaves a single rounding, in the last of 28 digits.
        let investment = risk.checked_mul(entry)?.checked_div(per_share)?;
        Some(Position {
            capital,
            risk,
            entry,
            stop,
            target,
            risk_per_share: per_share,
            quantity: risk.checked_div(per_share)?.round_dp_with_strategy(0, ToZero),
            investment,
            reward: gain.checked_mul(risk)?.checked_div(per_share)?,
            ratio: gain.checked_div(per_share)?,
            stop_percent: stop.checked_sub(entry)?.checked_mul(hundred)?.checked_div(entry)?,
            target_percent: gain.checked_mul(hundred)?.checked_div(entry)?,
            exposure: investment.checked_mul(hundred)?.checked_div(capital)?,
        })
    }
}

fn percent_of(amount: Decimal, percent: Decimal) -> Option<Decimal> {
    amount.checked_mul(percent)?.checked_div(Decimal::ONE_HUNDRED)
}

/// Capital and percentage from the settings.
fn settings(preferences: &Value) -> Result<(Decimal, Decimal), Fault> {
    let wanted = |name, title: &str, label: &str| {
        positive(text(preferences, name)).map_err(|why| Fault::setup(title, format!("{label} in the extension settings is not usable. {why}."), None))
    };
    Ok((wanted("capital", "Invalid Preference: Capital", "Trading Capital")?, wanted("riskPercent", "Invalid Preference: Risk %", "Risk per Trade (%)")?))
}

/// The position for a filled-in form, or what is wrong with which field.
fn calculate(mode: &str, capital: Decimal, risk_percent: Decimal, given: impl Fn(&str) -> String) -> Result<Position, Vec<(&'static str, String)>> {
    let mut wrong: Vec<(&'static str, String)> = vec![];
    let mut take = |id: &'static str| positive(&given(id)).map_err(|why| wrong.push((id, why))).unwrap_or_default();
    let entry = take("entry");
    let values: Vec<Decimal> = fields_of(mode).iter().copied().map(&mut take).collect();
    let value = |id: &str| fields_of(mode).iter().position(|field| *field == id).and_then(|at| values.get(at).copied()).unwrap_or_default();
    let below = |wrong: &[(&str, String)], id: &str| !wrong.iter().any(|(field, _)| *field == id || *field == "entry");
    if mode != PERCENT && below(&wrong, "slPrice") && value("slPrice") >= entry {
        wrong.push(("slPrice", "SL must be below Entry".into()));
    }
    if mode == FIXED_PRICE && below(&wrong, "targetPrice") && value("targetPrice") <= entry {
        wrong.push(("targetPrice", "Target must be above Entry".into()));
    }
    if mode == PERCENT && below(&wrong, "slPercent") && value("slPercent") >= Decimal::ONE_HUNDRED {
        wrong.push(("slPercent", "Must be below 100: a price cannot fall further than to zero".into()));
    }
    if mode == FIXED_RISK && below(&wrong, "fixedRiskAmt") && value("fixedRiskAmt") > capital {
        wrong.push(("fixedRiskAmt", "Fixed Risk Amount exceeds Capital".into()));
    }
    if !wrong.is_empty() {
        return Err(wrong);
    }
    let position = || {
        let risk = if mode == FIXED_RISK { value("fixedRiskAmt") } else { percent_of(capital, risk_percent)? };
        let stop = if mode == PERCENT { entry.checked_sub(percent_of(entry, value("slPercent"))?)? } else { value("slPrice") };
        let target = match mode {
            FIXED_PRICE => value("targetPrice"),
            PERCENT => entry.checked_add(percent_of(entry, value("targetPercent"))?)?,
            _ => entry.checked_add(entry.checked_sub(stop)?.checked_mul(value("rrr"))?)?,
        };
        Trade { capital, entry, stop, target, risk }.position()
    };
    position().ok_or_else(|| vec![("entry", "The result is too large to calculate".into())])
}

fn fixed(value: Decimal) -> String {
    format!("{:.2}", value.round_dp_with_strategy(2, MidpointAwayFromZero))
}

fn percent(value: Decimal) -> String {
    format!("{}%", fixed(value))
}

/// The exact value, or ten decimals of one that never ends.
fn raw(value: Decimal) -> String {
    value.round_dp_with_strategy(10, MidpointAwayFromZero).normalize().to_string()
}

fn money(value: Decimal, currency: &str) -> String {
    let sign = match currency {
        "USD" => "$",
        "INR" => "₹",
        "EUR" => "€",
        "JPY" | "CNY" => "¥",
        "GBP" => "£",
        "AUD" => "A$",
        "CAD" => "C$",
        "HKD" => "HK$",
        "KRW" => "₩",
        "SGD" => "S$",
        "NZD" => "NZ$",
        "BRL" => "R$",
        "RUB" => "₽",
        "ZAR" => "R ",
        _ => "CHF ",
    };
    let digits = fixed(value);
    let (whole, cents) = digits.split_once('.').unwrap_or((&digits, "00"));
    let grouped: Vec<String> = whole.chars().rev().collect::<Vec<_>>().chunks(3).map(|group| group.iter().collect()).collect();
    format!("{sign}{}.{cents}", grouped.join(",").chars().rev().collect::<String>())
}

/// Title, text and copied value of every result.
fn results(mode: &str, currency: &str, p: &Position) -> Vec<Value> {
    let with_percent = |value: String, share: Decimal| format!("{value} ({})", percent(share));
    [
        ("Mode", mode.to_owned(), mode.to_owned()),
        ("Capital", money(p.capital, currency), money(p.capital, currency)),
        ("Risk Amount", money(p.risk, currency), raw(p.risk)),
        ("Entry Price", fixed(p.entry), raw(p.entry)),
        ("Stop Loss", with_percent(fixed(p.stop), p.stop_percent), raw(p.stop)),
        ("Target", with_percent(fixed(p.target), p.target_percent), raw(p.target)),
        ("Risk / Share", fixed(p.risk_per_share), raw(p.risk_per_share)),
        ("Quantity (Position Size)", raw(p.quantity), raw(p.quantity)),
        ("Investment (Exposure)", with_percent(money(p.investment, currency), p.exposure), raw(p.investment)),
        ("Potential Reward", money(p.reward, currency), raw(p.reward)),
        ("Reward/Risk Ratio", fixed(p.ratio), raw(p.ratio)),
    ]
    .into_iter()
    .map(|(title, shown, copied)| json!({"title": title, "shown": shown, "copied": copied}))
    .collect()
}

struct Calculator {
    preferences: Value,
}

impl Calculator {
    fn draw_form(&self, screen: &Value, view: &mut View) -> Page {
        let (mode, currency) = (text(screen, "mode"), text(&self.preferences, "currencyCode"));
        let plan = settings(&self.preferences);
        let mut actions = vec![view.submit("Calculate", "calculate", Value::Null)];
        actions.push(view.action("Open Settings", "settings", Value::Null));
        let about = match &plan {
            Ok((capital, risk)) => format!("Capital: {} | Risk/Trade: {}% | Currency: {currency}. Change them in the extension settings.", money(*capital, currency), risk.normalize()),
            Err(fault) => fault.message.clone(),
        };
        let default_risk = plan.ok().and_then(|(capital, risk)| percent_of(capital, risk)).map(|risk| risk.round_dp_with_strategy(0, MidpointAwayFromZero).normalize().to_string());
        let callback = kit::live(view, "mode");
        let modes: Vec<Value> = MODES.iter().map(|mode| json!([mode, mode])).collect();
        let mut fields = vec![
            kit::describe("Your Settings", &about),
            kit::field("Dropdown", "mode", "Calculation Mode", &Value::Null, json!(mode), json!({"options": modes, "value": mode, "actionId": callback, "info": "How the stop loss and the target are given."})),
            kit::field("TextField", "entry", "Entry Price", screen, json!(""), json!({"placeholder": "100.50", "info": "The price at which you plan to buy."})),
        ];
        for id in fields_of(mode) {
            let Some((_, title, example, about)) = FIELDS.iter().find(|(field, ..)| field == id) else { continue };
            let default = match *id {
                "slPrice" | "targetPrice" => "",
                "fixedRiskAmt" => default_risk.as_deref().unwrap_or(example),
                _ => example,
            };
            fields.push(kit::field("TextField", id, title, screen, json!(default), json!({"placeholder": example, "info": about})));
        }
        Page::new("Position Size Calculator", kit::form(fields, actions))
    }
}

impl App for Calculator {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": "form", "mode": MODES[0]})
    }

    async fn load(&self, _ctx: &ExtensionContext, _screen: &mut Value) -> Result<(), Fault> {
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["kind"] == "form" {
            return self.draw_form(screen, view);
        }
        let all = kit::array(&screen["rows"]);
        let everything = all.iter().map(|row| format!("{}: {}", text(row, "title"), text(row, "copied"))).collect::<Vec<_>>().join("\n");
        let (found, hidden) = kit::window(screen, all.iter(), |row| format!("{} {}", text(row, "title"), text(row, "shown")));
        let mut rows = vec![];
        for row in found {
            let title = text(row, "title");
            let actions = vec![kit::copy(view, &format!("Copy {title}"), text(row, "copied"), &format!("Copied {title}")), kit::copy(view, "Copy All Results", &everything, "Copied All Results")];
            rows.push(Row { id: title, title, accessories: vec![note(text(row, "shown"))], actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            rows.push(kit::nothing(screen, "", "", &[]));
        }
        Page::new("Calculation Results", kit::searchable(screen, "Search results", hidden, rows))
    }

    async fn act(&self, _ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "mode" => {
                let chosen = kit::given(payload, "value");
                screen["mode"] = json!(MODES.iter().find(|mode| **mode == chosen).unwrap_or(&MODES[0]));
                screen["errors"] = Value::Null;
                Ok(After::Redraw)
            }
            "calculate" => {
                let mode = MODES.into_iter().find(|mode| screen["mode"] == *mode).unwrap_or(FIXED_PRICE);
                kit::typed(screen, payload);
                let (capital, risk) = settings(&self.preferences)?;
                let position = calculate(mode, capital, risk, |id| kit::given(payload, id).to_owned()).map_err(|wrong| kit::invalid(screen, payload, &wrong))?;
                Ok(After::Push(kit::listing("results", json!({"rows": results(mode, text(&self.preferences, "currencyCode"), &position)}))))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Calculator { preferences: payload["preferences"].clone() }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(mode: &str, values: &[(&str, &str)]) -> Result<Position, Vec<(&'static str, String)>> {
        let of = |id: &str| values.iter().find(|(name, _)| *name == id).map(|(_, value)| (*value).to_owned()).unwrap_or_default();
        calculate(mode, Decimal::from(200_000), Decimal::ONE, of)
    }

    /// What the original's own code printed for the same input with Node.js, in this order: risk,
    /// stop, target, risk per share, quantity, investment, reward, ratio, stop %, target %, exposure %.
    fn same_as_original(p: &Position, original: [f64; 11]) {
        let ours = [p.risk, p.stop, p.target, p.risk_per_share, p.quantity, p.investment, p.reward, p.ratio, p.stop_percent, p.target_percent, p.exposure];
        for (ours, theirs) in ours.iter().zip(original) {
            let ours: f64 = ours.to_string().parse().unwrap();
            assert!((ours - theirs).abs() <= theirs.abs() * 1e-12, "{ours} {theirs} {p:?}");
        }
    }

    #[test]
    fn results_match_the_original() {
        let p = run(FIXED_PRICE, &[("entry", "100.5"), ("slPrice", "98"), ("targetPrice", "105")]).unwrap();
        same_as_original(&p, [2000.0, 98.0, 105.0, 2.5, 800.0, 80400.0, 3600.0, 1.8, -2.487_562_189_054_726_6, 4.477_611_940_298_507, 40.2]);
        let p = run(RATIO, &[("entry", "250.35"), ("slPrice", "247.15"), ("rrr", "2.5")]).unwrap();
        same_as_original(&p, [2000.0, 247.15, 258.35, 3.2, 625.0, 156_468.75, 5000.0, 2.5, -1.278_210_505_292_585_8, 3.195_526_263_231_464_3, 78.234_375]);
        let p = run(PERCENT, &[("entry", "1234.56"), ("slPercent", "2"), ("targetPercent", "4")]).unwrap();
        same_as_original(&p, [2000.0, 1209.8688, 1283.9424, 24.6912, 81.0, 100_000.0, 4000.0, 2.0, -2.0, 4.0, 50.0]);
        let p = run(FIXED_RISK, &[("entry", "0.0345"), ("slPrice", "0.0312"), ("fixedRiskAmt", "1500"), ("rrr", "2")]).unwrap();
        same_as_original(&p, [1500.0, 0.0312, 0.0411, 0.0033, 454_545.0, 15_681.818_181_818_182, 3000.0, 2.0, -9.565_217_391_304_35, 19.130_434_782_608_7, 7.840_909_090_909_09]);
    }

    #[test]
    fn decimals_are_exact() {
        // 2000 / (1.1 - 1) is 20000. The original's binary fractions give 19999.
        let p = run(FIXED_PRICE, &[("entry", "1.1"), ("slPrice", "1"), ("targetPrice", "1.3")]).unwrap();
        assert_eq!([p.quantity, p.risk_per_share, p.ratio, p.investment].map(raw), ["20000", "0.1", "2", "22000"]);
        assert_eq!(raw(Decimal::from(2) / Decimal::from(3)), "0.6666666667");
        assert_eq!([money(Decimal::new(1_234_567_005, 3), "USD"), money(Decimal::from(999), "RUB"), money(Decimal::ZERO, "CHF")], ["$1,234,567.01", "₽999.00", "CHF 0.00"]);
    }

    #[test]
    fn wrong_input_is_named_by_field() {
        let wrong = run(FIXED_PRICE, &[("entry", ""), ("slPrice", "сто"), ("targetPrice", "-1")]).unwrap_err();
        assert_eq!(wrong, [("entry", "Required".into()), ("slPrice", "Must be a number".into()), ("targetPrice", "Cannot be negative".into())]);
        let wrong = run(FIXED_PRICE, &[("entry", "5"), ("slPrice", "5"), ("targetPrice", "4")]).unwrap_err();
        assert_eq!(wrong, [("slPrice", "SL must be below Entry".into()), ("targetPrice", "Target must be above Entry".into())]);
        assert!(run(FIXED_RISK, &[("entry", "10"), ("slPrice", "9"), ("fixedRiskAmt", "200001"), ("rrr", "0")]).unwrap_err().contains(&("rrr", "Cannot be zero".into())));
        assert_eq!(run(FIXED_RISK, &[("entry", "10"), ("slPrice", "9"), ("fixedRiskAmt", "200001"), ("rrr", "2")]).unwrap_err()[0].1, "Fixed Risk Amount exceeds Capital");
        assert!(run(PERCENT, &[("entry", "50"), ("slPercent", "120"), ("targetPercent", "5")]).unwrap_err()[0].1.contains("below 100"));
        for bad in ["1e5", "NaN", "inf", "1,5", "0.123456789", "9999999999999", &"9".repeat(500), "🚀"] {
            assert!(positive(bad).is_err(), "{bad}");
        }
        // The largest and smallest numbers never panic.
        for (entry, stop) in [("999999999999.99999999", "0.00000001"), ("999999999999.99999999", "999999999999.99999998"), ("0.00000002", "0.00000001")] {
            let _ = run(RATIO, &[("entry", entry), ("slPrice", stop), ("rrr", "999999999999")]);
        }
    }
}
