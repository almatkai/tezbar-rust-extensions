//! Banca d'Italia Currency Converter: a form that converts with the official rate of a day.
use crate::kit::{self, num, pref, text, Act, After, App, Fault, View};
use chrono::{Days, Local, NaiveDate};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://tassidicambio.bancaditalia.it/terzevalute-wf-web/rest/v1.0/dailyRates";
/// How far back to look for rates. Weekends and holidays have none, and neither does today
/// until the afternoon.
const LOOK_BACK: u64 = 6;

struct Converter;

fn decimals(prefs: &Value) -> usize {
    pref(prefs, "decimals").parse().ok().filter(|n| *n <= 12).unwrap_or(6)
}

/// `[code, currency, amount for one euro]`, sorted by code. Several countries can share a currency.
fn table(body: &Value) -> Result<Vec<(String, String, f64)>, String> {
    let rows = body["rates"].as_array().ok_or("Banca d'Italia sent an unexpected answer. Try again later.")?;
    let mut rates: Vec<(String, String, f64)> = rows
        .iter()
        .filter(|row| text(row, "exchangeConventionCode") == "C")
        .filter_map(|row| {
            let code = ui::clean_line(text(row, "isoCode"), 8);
            let rate = num(&row["avgRate"]).filter(|r| *r > 0.0)?;
            (!code.is_empty()).then(|| (code, ui::clean_line(text(row, "currency"), 80), rate))
        })
        .collect();
    if rates.is_empty() {
        return Ok(rates);
    }
    rates.push(("EUR".into(), "Euro".into(), 1.0));
    rates.sort_by(|a, b| a.0.cmp(&b.0));
    rates.dedup_by(|a, b| a.0 == b.0);
    Ok(rates)
}

async fn rates_of(day: NaiveDate) -> Result<Vec<(String, String, f64)>, String> {
    let query = kit::query(&[("currencyIsoCode", "EUR"), ("lang", "en"), ("referenceDate", &day.to_string())]);
    table(&web::Request::get(format!("{API}?{query}")).header("Accept", "application/json").json().await?)
}

/// The rates of `day`, or of the last day before it that has some.
async fn latest(day: NaiveDate) -> Result<(NaiveDate, Value), Fault> {
    let rates = rates_of(day).await?;
    if !rates.is_empty() {
        return Ok((day, json!(rates)));
    }
    let before: Vec<NaiveDate> = (1..=LOOK_BACK).filter_map(|n| day.checked_sub_days(Days::new(n))).collect();
    let answers = kit::fan_out(before.clone(), rates_of).await;
    for (earlier, answer) in before.into_iter().zip(answers) {
        // An earlier day must not stand in for one that merely failed to load.
        let rates = answer.unwrap_or_else(|| Err("Could not load the rates".into()))?;
        if !rates.is_empty() {
            return Ok((earlier, json!(rates)));
        }
    }
    Err(format!("Banca d'Italia has no rates for {}. Choose another date.", kit::day(&day.to_string())).into())
}

fn rate(rates: &Value, code: &str) -> Option<f64> {
    kit::array(rates).iter().find(|row| row[0] == code).and_then(|row| num(&row[2]))
}

fn convert(rates: &Value, amount: f64, from: &str, to: &str) -> Option<f64> {
    Some(amount / rate(rates, from)? * rate(rates, to)?).filter(|v| v.is_finite())
}

fn wanted_day(raw: &str) -> Result<NaiveDate, Fault> {
    let day = kit::date(raw.trim()).ok_or("Enter the date as year-month-day, for example 2024-03-15.")?;
    if day > Local::now().date_naive() {
        return Err("The reference date cannot be in the future.".into());
    }
    Ok(day)
}

impl Converter {
    fn chosen(screen: &Value, values: &Value) -> (String, String) {
        let read = |side: &str| {
            let picked = text(values, &format!("{side}{}", screen["turn"].as_u64().unwrap_or(0)));
            kit::first([picked.to_owned(), text(screen, side).to_owned()])
        };
        (read("from"), read("to"))
    }

    fn calculate(screen: &mut Value, prefs: &Value) -> Result<String, Fault> {
        let (from, to) = (text(screen, "from").to_owned(), text(screen, "to").to_owned());
        let amount: f64 = text(screen, "amount").parse().map_err(|_| "Enter an amount above zero, for example 12.50.")?;
        screen["result"] = Value::Null;
        let value = convert(&screen["rates"], amount, &from, &to)
            .ok_or_else(|| format!("There is no rate for {from} and {to} on this day. Choose other currencies."))?;
        let plain = format!("{value:.*}", decimals(prefs));
        let line = format!("{} {from} = {} {to}", kit::grouped(amount, 2), kit::grouped(value, decimals(prefs)));
        screen["result"] = json!({"plain": plain, "line": line});
        Ok(line)
    }
}

impl App for Converter {
    fn home(&self, _command: &str, _payload: &Value) -> Value {
        json!({"amount": "1"})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value, prefs: &Value) -> Result<(), Fault> {
        let day = kit::date(text(screen, "wanted")).unwrap_or_else(|| Local::now().date_naive());
        let (found, rates) = latest(day).await?;
        let saved = kit::choices(ctx).await;
        for (side, usual) in [("from", "EUR"), ("to", "USD")] {
            let options = [text(screen, side), text(&saved, side), usual, "EUR"];
            let choice = options.into_iter().find(|code| rate(&rates, code).is_some()).unwrap_or("EUR").to_owned();
            screen[side] = json!(choice);
        }
        screen["rates"] = rates;
        screen["wanted"] = json!(day.to_string());
        screen["day"] = json!(found.to_string());
        Self::calculate(screen, prefs).map(|_| ())
    }

    fn draw(&self, screen: &Value, _prefs: &Value, view: &mut View) -> (String, Value) {
        let turn = screen["turn"].as_u64().unwrap_or(0);
        let options: Vec<(String, String)> = kit::array(&screen["rates"])
            .iter()
            .map(|row| (kit::show(&row[0]), format!("{} - {}", kit::show(&row[0]), kit::show(&row[1]))))
            .collect();
        let (wanted, day) = (text(screen, "wanted"), text(screen, "day"));
        let note = if wanted == day {
            format!("Rates of {}", kit::day(day))
        } else {
            format!("No rates for {} yet or at all, so these are from {}", kit::day(wanted), kit::day(day))
        };
        let mut children = vec![
            kit::field("DatePicker", "referenceDate", "Reference Date", json!(wanted), json!({"placeholder": "2024-03-15", "required": true})),
            kit::select(&format!("from{turn}"), "From", text(screen, "from"), &options),
            kit::field("TextField", "fromAmount", "Amount", screen["amount"].clone(), json!({"placeholder": "1.00", "required": true})),
            kit::select(&format!("to{turn}"), "To", text(screen, "to"), &options),
            ui::node("Form.Description", json!({"title": "Rates", "text": note}), vec![]),
        ];
        let mut actions = vec![view.submit("Convert", "convert", Value::Null)];
        let result = &screen["result"];
        if result.is_object() {
            children.push(ui::node("Form.Description", json!({"title": "Result", "text": result["line"]}), vec![]));
            actions.push(kit::copy(view, "Copy Result", text(result, "plain"), "Result copied"));
        }
        actions.push(view.submit("Switch Currencies", "swap", Value::Null));
        ("Convert Currency".into(), kit::form(children, actions))
    }

    async fn act(&self, ctx: &ExtensionContext, act: Act<'_>, screen: &mut Value) -> Result<After, Fault> {
        let (mut from, mut to) = Self::chosen(screen, act.values);
        let raw = match act.values["fromAmount"].as_str() {
            Some(typed) => typed,
            None => text(screen, "amount"),
        };
        let amount = kit::amount(raw).ok_or("Enter an amount above zero, for example 12.50.")?;
        let day = wanted_day(kit::first([text(act.values, "referenceDate").into(), text(screen, "wanted").into()]).as_str())?;
        if act.verb == "swap" {
            std::mem::swap(&mut from, &mut to);
            screen["turn"] = json!(screen["turn"].as_u64().unwrap_or(0) + 1);
        }
        for (name, value) in [("from", &from), ("to", &to), ("amount", &amount)] {
            screen[name] = json!(value);
        }
        if text(screen, "wanted") != day.to_string() {
            let (found, rates) = latest(day).await?;
            screen["rates"] = rates;
            screen["wanted"] = json!(day.to_string());
            screen["day"] = json!(found.to_string());
        }
        let line = Self::calculate(screen, act.prefs)?;
        for (name, value) in [("from", from), ("to", to)] {
            let _ = kit::remember(ctx, name, json!(value)).await;
        }
        Ok(After::Said(line))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Converter, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(code: &str, rate: &str) -> Value {
        json!({"isoCode": code, "currency": "Name", "avgRate": rate, "exchangeConventionCode": "C"})
    }

    #[test]
    fn rates_are_unique_and_include_the_euro() {
        let rates = table(&json!({"rates": [row("XOF", "655.957"), row("USD", "1.25"), row("XOF", "655.957"), row("BAD", "N.A."), row("", "1"), 5]})).unwrap();
        assert_eq!(rates.iter().map(|r| r.0.as_str()).collect::<Vec<_>>(), ["EUR", "USD", "XOF"]);
        assert_eq!(table(&json!({"rates": []})).unwrap(), []);
        assert!(table(&json!([])).is_err() && table(&Value::Null).is_err());
    }

    #[test]
    fn two_foreign_currencies_go_through_the_euro() {
        let rates = json!(table(&json!({"rates": [row("USD", "1.25"), row("GBP", "0.5")]})).unwrap());
        assert_eq!(convert(&rates, 10.0, "EUR", "USD"), Some(12.5));
        assert_eq!(convert(&rates, 10.0, "USD", "EUR"), Some(8.0));
        assert_eq!(convert(&rates, 10.0, "USD", "GBP"), Some(4.0));
        assert_eq!(convert(&rates, 10.0, "USD", "XXX"), None);
    }

    #[test]
    fn only_real_days_up_to_today_are_accepted() {
        assert!(wanted_day(" 2024-03-15 ").is_ok() && wanted_day("2024-03-15T00:00:00Z").is_ok());
        for bad in ["", "15.03.2024", "2024-02-30", "2999-01-01", "вчера вечером"] {
            assert!(wanted_day(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn decimals_fall_back_to_six() {
        for (raw, expected) in [("0", 0), ("2", 2), ("", 6), ("many", 6), ("99", 6)] {
            assert_eq!(decimals(&json!({"decimals": raw})), expected, "{raw}");
        }
    }
}
