//! Requests to YNAB, its amounts and its dates.
use crate::{kit::{self, text, Fault}, money::Style};
use chrono::{Datelike, Local, Months, NaiveDate};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::{ui, web::{Body, Reply, Request}};

const API: &str = "https://api.ynab.com/v1";
const SITE: &str = "https://app.youneedabudget.com";
const SERVICE: &str = "YNAB";
const TOKENS: (&str, &str) = ("Open YNAB Developer Settings", "https://app.ynab.com/settings/developer");
/// The active budget, its currency and the period of the transaction list.
pub const STORE: &str = "budget";
pub const PERIODS: [&str; 5] = ["day", "week", "month", "quarter", "year"];

#[derive(Clone)]
pub struct Ynab {
    pub token: String,
    /// Fetch the list again after each change. Otherwise the answer to the change is used.
    pub quick: bool,
    pub live: bool,
}

/// What YNAB says about a refused request.
fn refused(reply: Reply) -> Fault {
    let Ok(answer) = reply.json() else {
        return kit::judge(reply, SERVICE).err().unwrap_or_else(|| "YNAB sent something unexpected.".into());
    };
    let error = &answer["error"];
    let detail = ui::clean_line(text(error, "detail"), 300);
    match text(error, "id") {
        "401" => Fault::setup("Token Not Accepted", "YNAB did not accept the personal access token. Create a new one in the YNAB developer settings and paste it into the extension settings.", Some(TOKENS)),
        "403.1" => Fault::titled("No Subscription", "The subscription of your YNAB account has ended."),
        "403.2" => Fault::titled("Trial Ended", "Your YNAB trial has ended."),
        "409" => Fault::titled("Conflict", "YNAB could not save this because it collides with something already there."),
        "429" => Fault::titled("Too Many Requests", "YNAB allows a limited number of requests per hour. Try again within the next hour."),
        "503" => Fault::titled("YNAB Is Down for Maintenance", "Try again later."),
        _ if reply.status == 400 && !detail.is_empty() => Fault::titled("YNAB Refused This", detail),
        _ => kit::judge(reply, SERVICE).err().unwrap_or_else(|| "YNAB sent something unexpected.".into()),
    }
}

fn unwrap(reply: Reply) -> Result<Value, Fault> {
    if !reply.ok() {
        return Err(refused(reply));
    }
    let mut answer = kit::judge(reply, SERVICE)?;
    match kit::take(&mut answer, "data") {
        data @ Value::Object(_) => Ok(data),
        _ => Err(Fault::titled("Unreadable Answer", "YNAB sent something unexpected. Try again later.")),
    }
}

impl Ynab {
    pub fn new(preferences: &Value) -> Self {
        Self {
            token: text(preferences, "apiToken").trim().to_owned(),
            quick: preferences["quickRevalidate"] != false,
            live: preferences["liveDistribute"] != false,
        }
    }

    fn ready(&self) -> Result<(), Fault> {
        if self.token.is_empty() {
            return Err(Fault::setup("Set Up YNAB", "Create a personal access token in the YNAB developer settings and paste it into the extension settings.", Some(TOKENS)));
        }
        Ok(())
    }

    /// The `data` of an answer.
    pub async fn get(&self, path: &str) -> Result<Value, Fault> {
        self.ready()?;
        let reply = kit::read(|| Request::get(format!("{API}{path}")).bearer(&self.token).limit(24 * 1024 * 1024).timeout(25)).await?;
        unwrap(reply)
    }

    /// One list out of an answer.
    pub async fn list(&self, path: &str, name: &str) -> Result<Vec<Value>, Fault> {
        match kit::take(&mut self.get(path).await?, name) {
            Value::Array(rows) => Ok(rows.into_iter().filter(|row| row["deleted"] != true).collect()),
            _ => Err(Fault::titled("Unreadable Answer", "YNAB sent something unexpected. Try again later.")),
        }
    }

    /// Sends a change once.
    pub async fn change(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, Fault> {
        self.ready()?;
        let request = Request::new(method, format!("{API}{path}")).bearer(&self.token).timeout(25);
        unwrap(kit::write(request.body(body.map_or(Body::Empty, Body::Json))).await?)
    }
}

pub fn segment(id: &str) -> String {
    sdk::encode_component(id)
}

/// The path of the active budget with `rest` behind it.
pub fn path(budget: &Value, rest: &str) -> String {
    format!("/budgets/{}{rest}", segment(text(budget, "id")))
}

pub fn site(budget: &Value, account: &str) -> String {
    let start = format!("{SITE}/{}", segment(text(budget, "id")));
    if account.is_empty() { format!("{start}/budget") } else { format!("{start}/accounts/{}", segment(account)) }
}

/// The saved choice; null when no budget was chosen yet.
pub async fn active(ctx: &ExtensionContext) -> Result<Value, String> {
    let saved = sdk::read_store(ctx, STORE).await?;
    Ok(if text(&saved, "id").is_empty() { Value::Null } else { saved })
}

/// How a budget writes money. YNAB counts thousandths of the unit.
pub fn style(budget: &Value) -> Style {
    let currency = &budget["currency"];
    let base = Style { scale: 3, ..Style::plain(2, "") };
    if !currency.is_object() {
        return base;
    }
    let part = |name: &str| ui::bounded(text(currency, name), 10);
    let decimal = part("decimal_separator");
    Style {
        digits: currency["decimal_digits"].as_u64().and_then(|n| u32::try_from(n).ok()).unwrap_or(2).min(3),
        group: part("group_separator"),
        decimal: if decimal.is_empty() { ".".into() } else { decimal },
        symbol: if currency["display_symbol"] == false { String::new() } else { part("currency_symbol") },
        symbol_first: currency["symbol_first"] != false,
        ..base
    }
}

/// The same without the currency sign, for form fields.
pub fn bare(style: &Style) -> Style {
    Style { symbol: String::new(), ..style.clone() }
}

pub fn today() -> NaiveDate {
    Local::now().date_naive()
}

/// The first day of a period that ends today.
pub fn since(period: &str, today: NaiveDate) -> NaiveDate {
    let back = |months: u32| today.checked_sub_months(Months::new(months));
    match period {
        "day" => today.pred_opt(),
        "week" => today.checked_sub_days(chrono::Days::new(7)),
        "quarter" => back(3),
        "year" => back(12),
        _ => back(1),
    }
    .unwrap_or(today)
}

/// "2026-01-31", also at the start of a longer time.
pub fn date(raw: &str) -> Option<NaiveDate> {
    raw.trim().get(..10).and_then(|day| day.parse().ok())
}

/// "January 31, 2026".
pub fn long(raw: &str) -> String {
    date(raw).map_or_else(|| ui::clean_line(raw, 40), |day| day.format("%B %-d, %Y").to_string())
}

/// "Yesterday", "Last Friday", "in 3 months".
pub fn near(raw: &str, today: NaiveDate) -> String {
    let Some(day) = date(raw) else { return ui::clean_line(raw, 40) };
    let days = day.signed_duration_since(today).num_days();
    let far = days.unsigned_abs();
    let span = match far {
        0..=25 => (far, "day"),
        26..=319 => (((far + 15) / 30).max(1), "month"),
        _ => (((far + 182) / 365).max(1), "year"),
    };
    let words = if span.0 == 1 { format!("1 {}", span.1) } else { format!("{} {}s", span.0, span.1) };
    match days {
        0 => "Today".into(),
        -1 => "Yesterday".into(),
        1 => "Tomorrow".into(),
        -6..=-2 => format!("Last {}", day.format("%A")),
        2..=6 => day.format("%A").to_string(),
        n if n < 0 => format!("{words} ago"),
        _ => format!("in {words}"),
    }
}

/// The first day of a month, the way YNAB names months.
pub fn month(day: NaiveDate) -> String {
    format!("{:04}-{:02}-01", day.year(), day.month())
}

/// A colour of YNAB as a colour of the app.
pub fn flag(name: &str) -> Option<&'static str> {
    FLAGS.into_iter().find(|flag| *flag == name)
}

pub const FLAGS: [&str; 6] = ["red", "orange", "yellow", "green", "blue", "purple"];

/// Colours for a row of tags.
pub fn colour(index: usize) -> &'static str {
    ["green", "blue", "magenta", "orange", "purple", "red"].get(index % 6).copied().unwrap_or("blue")
}

/// The choice that is saved for `budget`, an entry of the budget list.
pub fn choice(budget: &Value) -> Value {
    json!({"id": kit::id(&budget["id"]), "name": ui::clean_line(text(budget, "name"), 200), "currency": budget["currency_format"]})
}

#[cfg(test)]
pub fn dollars() -> Value {
    json!({"id": "b", "name": "Дом", "currency": {"decimal_digits": 2, "decimal_separator": ".", "group_separator": ",", "currency_symbol": "$", "symbol_first": true, "display_symbol": true}})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::money;

    #[test]
    fn amounts_follow_the_budget() {
        assert_eq!(money::write(-1_234_560, &style(&dollars())), "-$1,234.56");
        let euro = json!({"currency": {"decimal_digits": 2, "decimal_separator": ",", "group_separator": ".", "currency_symbol": "€", "symbol_first": false, "display_symbol": true}});
        assert_eq!((money::write(1_234_560, &style(&euro)), money::typed("1.234,56", &bare(&style(&euro)))), ("1.234,56€".into(), Ok(1_234_560)));
        assert_eq!(money::write(5_000, &style(&json!({"currency": null}))), "5.00");
        let hidden = json!({"currency": {"decimal_digits": 0, "group_separator": " ", "currency_symbol": "₸", "display_symbol": false}});
        assert_eq!(money::write(12_345_000, &style(&hidden)), "12 345");
    }

    #[test]
    fn days_are_named() {
        let today = date("2026-03-11").unwrap();
        for (day, name) in [("2026-03-11", "Today"), ("2026-03-10", "Yesterday"), ("2026-03-12", "Tomorrow"), ("2026-03-06", "Last Friday"), ("2026-03-14", "Saturday"), ("2026-03-01", "10 days ago"), ("2026-02-10", "1 month ago"), ("2026-06-11", "in 3 months"), ("2025-03-11", "1 year ago"), ("oops", "oops"), ("", ""), ("ёёёёёёёёё", "ёёёёёёёёё")] {
            assert_eq!(near(day, today), name, "{day}");
        }
        assert_eq!((long("2026-01-05T00:00:00Z"), month(today)), ("January 5, 2026".into(), "2026-03-01".into()));
        let from = |period| since(period, date("2026-03-31").unwrap()).to_string();
        assert_eq!(PERIODS.map(from), ["2026-03-30", "2026-03-24", "2026-02-28", "2025-12-31", "2025-03-31"]);
    }

    #[test]
    fn refusals_become_sentences() {
        let reply = |status, body: Value| Reply { status, headers: Default::default(), body: body.to_string().into_bytes() };
        let error = |status, id: &str| refused(reply(status, json!({"error": {"id": id, "detail": "The date is wrong"}})));
        assert!(error(401, "401").settings && error(403, "403.1").message.contains("subscription"));
        assert_eq!(error(400, "400").message, "The date is wrong");
        assert_eq!((error(404, "404.2").title, error(429, "429").title), ("Not Found".into(), "Too Many Requests".into()));
        assert_eq!(unwrap(reply(200, json!([]))).unwrap_err().title, "Unreadable Answer");
    }
}
