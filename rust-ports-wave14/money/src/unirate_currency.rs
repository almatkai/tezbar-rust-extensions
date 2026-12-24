//! UniRate Currency: a conversion form and a table of current rates.
use crate::kit::{self, num, pref, text, Act, After, App, Fault, Row, View};
use chrono::{Local, NaiveDate};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.unirateapi.com/api";
const KEY_PAGE: (&str, &str) = ("Get an API Key", "https://unirateapi.com/register");
/// The oldest day with rates.
const FIRST_DAY: Option<NaiveDate> = NaiveDate::from_ymd_opt(1999, 1, 4);

struct UniRate;

fn is_code(code: &str) -> bool {
    (3..=5).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_uppercase())
}

fn default_base(prefs: &Value) -> String {
    let code = pref(prefs, "default_base").to_uppercase();
    if is_code(&code) { code } else { "USD".into() }
}

fn decimals(prefs: &Value) -> usize {
    pref(prefs, "decimals").parse().ok().filter(|n| *n <= 12).unwrap_or(4)
}

async fn call(prefs: &Value, path: &str, params: &[(&str, &str)]) -> Result<Value, Fault> {
    let key = pref(prefs, "api_key");
    if key.is_empty() {
        return Err(Fault::setup("Add your UniRate API key in the extension settings. A free key is enough for current rates.", Some(KEY_PAGE)));
    }
    let mut all = params.to_vec();
    all.push(("api_key", key));
    let reply = web::Request::get(format!("{API}{path}?{}", kit::query(&all))).header("Accept", "application/json").send().await?;
    match reply.status {
        401 => return Err(Fault::setup("UniRate does not accept this API key. Check it in the extension settings.", Some(KEY_PAGE))),
        403 => return Err("This needs a UniRate Pro key. Free keys cover current rates only.".into()),
        // An unknown currency or a day without rates; the service says which.
        400 | 404 | 422 => {
            let body = reply.json().unwrap_or_default();
            let reason = kit::first([kit::show(&body["message"]), kit::show(&body["error"])]).replace(key, "***");
            let reason = if reason.is_empty() { "UniRate could not answer this request".into() } else { format!("UniRate says: {reason}") };
            return Err(ui::clean_line(&reason, 300).into());
        }
        _ => {}
    }
    Ok(reply.success()?.json()?)
}

/// Rates for one unit of `base`, sorted by code: `[["EUR", 0.92], ...]`.
async fn rates(prefs: &Value, base: &str) -> Result<(Value, String), Fault> {
    let data = call(prefs, "/rates", &[("from", base)]).await?;
    let mut rows: Vec<(String, f64)> = data["rates"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(code, rate)| Some((ui::clean_line(code, 12), num(rate).filter(|r| *r > 0.0)?)))
        .collect();
    if rows.is_empty() {
        return Err(format!("UniRate has no rates for {base}. Choose another currency.").into());
    }
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rows.truncate(1000);
    Ok((json!(rows), kit::show(&data["date"])))
}

fn codes(rows: &Value, base: &str) -> Vec<String> {
    let mut codes: Vec<String> = kit::array(rows).iter().filter_map(|r| r[0].as_str().map(str::to_owned)).collect();
    if !codes.iter().any(|c| c == base) {
        codes.push(base.into());
        codes.sort();
    }
    codes
}

/// The day to convert at: `None` for today's rate.
fn past_day(values: &Value) -> Result<Option<String>, Fault> {
    if values["useHistorical"] != true {
        return Ok(None);
    }
    let raw = text(values, "historicalDate").trim();
    let day = kit::date(raw).ok_or("Enter the date as year-month-day, for example 2024-03-15.")?;
    if FIRST_DAY.is_some_and(|first| day < first) || day > Local::now().date_naive() {
        return Err("Rates start on 1999-01-04 and end today. Choose a day in between.".into());
    }
    Ok(Some(day.to_string()))
}

impl UniRate {
    /// The form gives its currency fields a new id after a swap, because the app keeps what the
    /// user chose in a field as long as its id stays.
    fn chosen(screen: &Value, values: &Value) -> (String, String) {
        let read = |side: &str| {
            let picked = text(values, &format!("{side}{}", screen["turn"].as_u64().unwrap_or(0)));
            if picked.is_empty() { text(screen, side).to_owned() } else { picked.to_owned() }
        };
        (read("from"), read("to"))
    }

    fn form(screen: &Value, prefs: &Value, view: &mut View) -> (String, Value) {
        let turn = screen["turn"].as_u64().unwrap_or(0);
        let options: Vec<_> = kit::array(&screen["codes"]).iter().map(|c| (kit::show(c), kit::show(c))).collect();
        let past = screen["past"] == true;
        let toggle = view.callback("past", Value::Null);
        let mut fields = vec![
            kit::field("TextField", "amount", "Amount", json!("1"), json!({"placeholder": "1.00", "required": true})),
            kit::select(&format!("from{turn}"), "From", text(screen, "from"), &options),
            kit::select(&format!("to{turn}"), "To", text(screen, "to"), &options),
            ui::node("Form.Separator", json!({}), vec![]),
            kit::field("Checkbox", "useHistorical", "Past Date", json!(past), json!({"label": "Use the rate of a past day (needs a Pro key)", "actionId": toggle})),
        ];
        if past {
            let today = Local::now().format("%Y-%m-%d").to_string();
            fields.push(kit::field("DatePicker", "historicalDate", "Date", json!(today), json!({"placeholder": "2024-03-15"})));
        }
        let mut actions = vec![view.submit("Convert", "convert", Value::Null)];
        let result = &screen["result"];
        if let Some(value) = num(&result["value"]) {
            let line = result_line(result, value, decimals(prefs));
            fields.push(ui::node("Form.Description", json!({"title": "Result", "text": line}), vec![]));
            actions.push(kit::copy(view, "Copy Result", &value.to_string(), "Result copied"));
        }
        actions.push(view.submit("Switch Currencies", "swap", Value::Null));
        ("Convert Currency".into(), kit::form(fields, actions))
    }

    fn table(screen: &Value, prefs: &Value, view: &mut View) -> (String, Value) {
        let (base, date, digits) = (text(screen, "base"), text(screen, "date"), decimals(prefs));
        let known = codes(&screen["rates"], base);
        let bases = view.dropdown("Base Currency", base, "base", known.iter().map(|c| (c.as_str(), c.as_str())));
        let refresh = kit::refresh(view);
        let rows = kit::array(&screen["rates"])
            .iter()
            .filter_map(|row| {
                let (code, rate) = (row[0].as_str()?, num(&row[1])?);
                let exact = format!("1 {base} = {rate} {code}");
                let actions = vec![
                    kit::copy(view, "Copy Rate", &rate.to_string(), "Rate copied"),
                    kit::copy(view, "Copy as Text", &exact, "Rate copied"),
                    view.action(&format!("Use {code} as Base"), "base", code),
                    refresh.clone(),
                ];
                let subtitle = format!("1 {base} = {} {code}", readable(rate, digits));
                Some(Row { id: code, title: code, subtitle: &subtitle, notes: vec![date.to_owned()], actions, ..Row::default() }.build())
            })
            .collect();
        let placeholder = format!("Search currencies (1 {base} = ?)");
        (format!("Rates for 1 {base}"), kit::list(rows, json!({"searchBarPlaceholder": placeholder, "searchBarAccessory": bases})))
    }
}

/// A rate that would round to zero is shown with its first digits instead.
fn readable(value: f64, digits: usize) -> String {
    let shown = kit::grouped(value, digits);
    if value > 0.0 && !shown.bytes().any(|b| (b'1'..=b'9').contains(&b)) {
        let zeros = (-value.log10()).max(0.0) as usize;
        return format!("{value:.*}", (zeros + 3).min(24));
    }
    shown
}

fn result_line(result: &Value, value: f64, digits: usize) -> String {
    let amount = num(&result["amount"]).unwrap_or(0.0);
    let when = text(result, "date");
    format!(
        "{} {} = {} {} ({})",
        readable(amount, digits),
        text(result, "from"),
        readable(value, digits),
        text(result, "to"),
        if when.is_empty() { "current rate" } else { when },
    )
}

impl App for UniRate {
    fn home(&self, command: &str, _payload: &Value) -> Value {
        json!({"kind": command})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value, prefs: &Value) -> Result<(), Fault> {
        let default = default_base(prefs);
        let saved = kit::choices(ctx).await;
        // A changed default in the settings wins over what was chosen before the change.
        let last = |name: &str| if saved[name]["default"] == default.as_str() { &saved[name] } else { &Value::Null };
        if screen["kind"] == "rates" {
            let base = kit::first([text(screen, "base").into(), text(last("rates"), "base").into(), default]);
            screen["base"] = json!(base);
            let (rows, date) = match rates(prefs, &base).await {
                Ok(found) => found,
                Err(fault) => {
                    // "Refresh" then starts from the default again instead of repeating a bad choice.
                    screen["base"] = Value::Null;
                    return Err(fault);
                }
            };
            screen["rates"] = rows;
            screen["date"] = json!(date);
            return Ok(());
        }
        let (rows, _) = rates(prefs, &default).await?;
        let codes = codes(&rows, &default);
        let known = |code: &str| codes.iter().any(|c| c == code);
        let last = last("convert");
        for (side, fallback) in [("from", default.as_str()), ("to", if default == "EUR" { "USD" } else { "EUR" })] {
            let options = [text(screen, side), text(last, side), fallback];
            let choice = options.into_iter().find(|code| known(code)).unwrap_or(&default).to_owned();
            screen[side] = json!(choice);
        }
        screen["codes"] = json!(codes);
        Ok(())
    }

    fn draw(&self, screen: &Value, prefs: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "rates" => Self::table(screen, prefs, view),
            _ => Self::form(screen, prefs, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, act: Act<'_>, screen: &mut Value) -> Result<After, Fault> {
        let default = default_base(act.prefs);
        match act.verb {
            "base" => {
                let base = act.data.as_str().unwrap_or(text(act.values, "value")).to_owned();
                if !is_code(&base) {
                    return Err("Choose a currency from the list".into());
                }
                let (rows, date) = rates(act.prefs, &base).await?;
                screen["base"] = json!(base);
                screen["rates"] = rows;
                screen["date"] = json!(date);
                let _ = kit::remember(ctx, "rates", json!({"base": base, "default": default})).await;
                Ok(After::Redraw)
            }
            "past" => {
                screen["past"] = json!(act.values["value"] == true);
                Ok(After::Redraw)
            }
            "swap" => {
                let (from, to) = Self::chosen(screen, act.values);
                screen["from"] = json!(to);
                screen["to"] = json!(from);
                screen["turn"] = json!(screen["turn"].as_u64().unwrap_or(0) + 1);
                screen["result"] = Value::Null;
                Ok(After::Redraw)
            }
            "convert" => {
                let (from, to) = Self::chosen(screen, act.values);
                screen["from"] = json!(from);
                screen["to"] = json!(to);
                screen["result"] = Value::Null;
                let amount = kit::amount(text(act.values, "amount")).ok_or("Enter an amount above zero, for example 12.50.")?;
                if !is_code(&from) || !is_code(&to) {
                    return Err("Choose both currencies".into());
                }
                let day = past_day(act.values)?;
                let mut params = vec![("from", from.as_str()), ("to", to.as_str()), ("amount", amount.as_str())];
                let path = if let Some(day) = &day {
                    params.push(("date", day));
                    "/historical/convert"
                } else {
                    "/convert"
                };
                let data = call(act.prefs, path, &params).await?;
                let value = num(&data["result"]).ok_or("UniRate sent no result. Try again.")?;
                let date = kit::first([kit::show(&data["date"]), day.unwrap_or_default()]);
                let result = json!({"amount": amount, "from": from, "to": to, "value": value, "date": date});
                let line = result_line(&result, value, decimals(act.prefs));
                screen["result"] = result;
                let _ = kit::remember(ctx, "convert", json!({"from": from, "to": to, "default": default})).await;
                Ok(After::Said(line))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&UniRate, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preferences_fall_back_to_sane_values() {
        assert_eq!(default_base(&json!({"default_base": " eur "})), "EUR");
        assert_eq!(default_base(&json!({"default_base": "рубль"})), "USD");
        for (raw, expected) in [("0", 0), ("12", 12), ("13", 4), ("-1", 4), ("два", 4)] {
            assert_eq!(decimals(&json!({"decimals": raw})), expected, "{raw}");
        }
    }

    #[test]
    fn a_small_rate_is_not_shown_as_zero() {
        assert_eq!(readable(0.92, 4), "0.9200");
        assert_eq!(readable(1234.5, 2), "1,234.50");
        assert_eq!(readable(0.0000213, 4), "0.0000213");
        assert_eq!(readable(5e-324, 0).len(), 26);
    }

    #[test]
    fn only_days_with_rates_are_accepted() {
        let day = |raw: &str| past_day(&json!({"useHistorical": true, "historicalDate": raw}));
        assert_eq!(day("2024-03-15T00:00:00Z").unwrap().as_deref(), Some("2024-03-15"));
        assert_eq!(past_day(&json!({"historicalDate": "x"})).unwrap(), None);
        for bad in ["", "15.03.2024", "1999-01-03", "2999-01-01", "2024-02-30", "вчера вечером"] {
            assert!(day(bad).is_err(), "{bad}");
        }
    }
}
