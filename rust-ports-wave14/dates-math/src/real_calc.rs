//! Real Calc: Brazilian inflation adjustment with the monthly indices of the Central Bank (SGS).
use crate::kit;
use chrono::{Datelike, Local, NaiveDate};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const INDICES: [(&str, &str); 5] = [("433", "IPCA"), ("10764", "IPCA-E"), ("188", "INPC"), ("189", "IGP-M"), ("192", "INCC")];

/// The monthly change in percent, by year and month.
type Rates = BTreeMap<(i32, u32), f64>;

fn index_name(code: &str) -> Option<&'static str> {
    INDICES.iter().find(|(known, _)| *known == code).map(|(_, name)| *name)
}

fn brazilian(value: f64, decimals: usize) -> String {
    kit::grouped(value, decimals, ".", ",")
}

fn reais(value: f64) -> String {
    match brazilian(value.abs(), 2) {
        text if value < 0. => format!("-R$ {text}"),
        text => format!("R$ {text}"),
    }
}

fn shown(date: NaiveDate) -> String {
    date.format("%d/%m/%Y").to_string()
}

/// How many units of the money of that day make one real of today.
fn currency_reforms(date: NaiveDate) -> f64 {
    match (date.year(), date.month(), date.day()) {
        day if day < (1967, 2, 13) => 2750e12,
        day if day < (1986, 2, 28) => 2750e9,
        day if day < (1989, 1, 16) => 2750e6,
        day if day < (1993, 8, 1) => 2750e3,
        day if day < (1994, 7, 1) => 2750.,
        _ => 1.,
    }
}

fn days_in(year: i32, month: u32) -> u32 {
    let next = if month == 12 { NaiveDate::from_ymd_opt(year + 1, 1, 1) } else { NaiveDate::from_ymd_opt(year, month + 1, 1) };
    next.and_then(|d| d.pred_opt()).map_or(30, |d| d.day())
}

/// Multiplies the monthly rates between two days. A partial month counts by its share of days.
fn factor(start: NaiveDate, end: NaiveDate, rates: &Rates) -> Result<f64, String> {
    let (first, last) = ((start.year(), start.month()), (end.year(), end.month()));
    let mut at = first;
    let mut product = 1.;
    while at <= last {
        let Some(rate) = rates.get(&at) else {
            if at == first || rates.keys().any(|month| *month > at && *month <= last) {
                return Err(format!("The index has no value for {:02}/{}", at.1, at.0));
            }
            // The newest months are not published yet.
            break;
        };
        let days = days_in(at.0, at.1);
        let from = if at == first { start.day() - 1 } else { 0 };
        let to = if at == last { end.day() - 1 } else { days };
        product *= (1. + rate / 100.).powf(f64::from(to.saturating_sub(from)) / f64::from(days));
        at = if at.1 == 12 { (at.0 + 1, 1) } else { (at.0, at.1 + 1) };
    }
    Ok(product / currency_reforms(start))
}

fn parse(reply: &Value) -> Option<Rates> {
    reply
        .as_array()?
        .iter()
        .map(|row| {
            let date = kit::date(row["data"].as_str()?)?;
            let rate = row["valor"].as_f64().or_else(|| row["valor"].as_str()?.trim().parse().ok())?;
            (rate.is_finite() && rate > -100.).then_some(((date.year(), date.month()), rate))
        })
        .collect()
}

async fn rates(code: &str, start: NaiveDate, end: NaiveDate) -> Result<Rates, String> {
    let name = index_name(code).ok_or("Choose a price index")?;
    let url = format!(
        "https://api.bcb.gov.br/dados/serie/bcdata.sgs.{code}/dados?formato=json&dataInicial={}&dataFinal={}",
        start.format("01/%m/%Y"),
        shown(end),
    );
    let none = || format!("The Central Bank has no {name} values for this period");
    let reply = Request::get(url).timeout(30).send().await?;
    if reply.status == 404 {
        return Err(none());
    }
    let rates = parse(&reply.success()?.json()?).ok_or("The Central Bank sent an answer that cannot be read. Try again later")?;
    if rates.is_empty() {
        return Err(none());
    }
    Ok(rates)
}

// ---- The form ----

struct Input {
    value: f64,
    start: NaiveDate,
    end: NaiveDate,
    code: String,
}

/// The input, or the message for each wrong field.
fn read(form: &Value, today: NaiveDate) -> Result<Input, Value> {
    let mut errors = json!({});
    let money = ui::text(form, "value").trim();
    let money = money.strip_prefix("R$").or(money.strip_prefix("r$")).unwrap_or(money);
    let value = kit::amount(money, Some('.')).filter(|v| *v > 0. && *v < 1e15);
    if value.is_none() {
        errors["value"] = json!("Enter an amount, for example 1.234,56");
    }
    let mut date = |key: &str| {
        let day = kit::date(ui::text(form, key));
        match day {
            None => errors[key] = json!("Enter a date, for example 31/12/2020"),
            Some(day) if day > today => errors[key] = json!("A future date cannot be used"),
            _ => {}
        }
        day
    };
    let (start, end) = (date("start"), date("end"));
    if let (Some(start), Some(end)) = (start, end) {
        if end < start {
            errors["end"] = json!("The end is before the start");
        }
    }
    let code = ui::text(form, "index").to_owned();
    if index_name(&code).is_none() {
        errors["index"] = json!("Choose a price index");
    }
    match (value, start, end) {
        (Some(value), Some(start), Some(end)) if errors == json!({}) => Ok(Input { value, start, end, code }),
        _ => Err(errors),
    }
}

fn form(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let ids = vec![view.submit("Calculate", "calculate", Value::Null)];
    let (values, errors) = (&state["form"], &state["errors"]);
    let field = |kind: &str, id: &str, title: &str, placeholder: &str| {
        let mut props = json!({"id": id, "title": title, "placeholder": placeholder, "value": ui::text(values, id)});
        if let Some(error) = errors[id].as_str() {
            props["error"] = json!(error);
        }
        ui::node(kind, props, vec![])
    };
    let mut index = field("Form.Dropdown", "index", "Price Index", "");
    index["children"] = INDICES.iter().map(|(code, name)| ui::node("Form.Dropdown.Item", json!({"value": code, "title": name}), vec![])).collect();
    let fields = vec![
        field("Form.TextField", "value", "Amount (R$)", "1.234,56"),
        field("Form.DatePicker", "start", "Start Date", "dd/mm/yyyy"),
        field("Form.DatePicker", "end", "End Date", "dd/mm/yyyy"),
        index,
    ];
    view.finish(state, "Update Value by Price Index", ui::node("Form", json!({"actionIds": ids}), fields))
}

fn result(input: &Input, rates: &Rates, factor: f64, state: &mut Value) -> Value {
    let name = index_name(&input.code).unwrap_or_default();
    let updated = reais(input.value * factor);
    let written = brazilian(factor, 10);
    let change = format!("{}%", brazilian((factor - 1.) * 100., 2));
    let facts = [
        ("Original value", reais(input.value)), ("Updated value", updated.clone()), ("Start date", shown(input.start)),
        ("End date", shown(input.end)), ("Price index", name.to_owned()), ("Change", change.clone()), ("Factor", written.clone()),
    ];
    let used = rates.range((input.start.year(), input.start.month())..=(input.end.year(), input.end.month()));
    let months: Vec<(String, String)> = used.map(|((y, m), rate)| (format!("{m:02}/{y}"), format!("{}%", brazilian(*rate, 2)))).collect();
    let last = months.last().map(|m| m.0.clone()).unwrap_or_default();
    let mut notes = vec![];
    if last != input.end.format("%m/%Y").to_string() {
        notes.push(format!("The newest published month is {last}; later months are not included."));
    }
    if currency_reforms(input.start) > 1. {
        notes.push("The factor includes the change from the old currency to the real.".into());
    }
    let mut report: String = facts.iter().map(|(title, text)| format!("{title}: {text}\n")).collect();
    report.push_str(&format!("Calculation: {} × {written} = {updated}\n", reais(input.value)));
    report.push_str(&format!("Monthly rates: {}\n", months.iter().map(|(m, r)| format!("{m} {r}")).collect::<Vec<_>>().join("; ")));
    notes.iter().for_each(|note| report.push_str(&format!("{note}\n")));

    let mut markdown = format!("# {updated}\n\n{} × {written}\n\n", reais(input.value));
    notes.iter().for_each(|note| markdown.push_str(&format!("{note}\n\n")));
    markdown.push_str("| Month | Rate |\n| --- | ---: |\n");
    // A long period would make an endless table; the report always has every month.
    let hidden = months.len().saturating_sub(120);
    months.iter().rev().take(120).for_each(|(month, rate)| markdown.push_str(&format!("| {month} | {rate} |\n")));
    if hidden > 0 {
        markdown.push_str(&format!("\n{hidden} earlier months are in the copied report.\n"));
    }

    let mut view = ui::View::default();
    let ids = vec![
        view.action("Copy Updated Value", "copy", updated),
        view.action("Copy Factor", "copy", written),
        view.action("Copy Report", "copy", report),
    ];
    let back = view.callback("form", Value::Null);
    let label = |(title, text): &(&str, String)| ui::node("Detail.Metadata.Label", json!({"title": title, "text": text}), vec![]);
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": ids, "backActionId": back}), vec![]);
    root["metadata"] = ui::node("Detail.Metadata", json!({}), facts.iter().map(label).collect());
    view.finish(state, &format!("{name} Adjustment"), root)
}

async fn calculate(state: &mut Value) -> Value {
    let input = match read(&state["form"], Local::now().date_naive()) {
        Ok(input) => input,
        Err(errors) => {
            state["errors"] = errors;
            return form(state);
        }
    };
    state["errors"] = Value::Null;
    let found = rates(&input.code, input.start, input.end).await;
    match found.and_then(|rates| Ok((factor(input.start, input.end, &rates)?, rates))) {
        Ok((factor, rates)) => result(&input, &rates, factor, state),
        Err(problem) => {
            let mut view = ui::View::default();
            let ids = vec![view.action("Refresh", "calculate", "again"), view.action("Change Values", "form", Value::Null)];
            let back = view.callback("form", Value::Null);
            let markdown = format!("# No result\n\n{}", ui::escape_markdown(&problem));
            let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": ids, "backActionId": back}), vec![]);
            view.finish(state, "Update Value by Price Index", root)
        }
    }
}

// ---- The factors command ----

async fn factors(ctx: &ExtensionContext, arguments: &Value) -> CoreResult {
    let today = Local::now().date_naive();
    let end = match ui::text(arguments, "endDate").trim() {
        "" => today,
        text => kit::date(text).ok_or("The end date is not a date. Write it like 31/12/2025")?,
    };
    if end > today {
        return Err("The end date is in the future".into());
    }
    let selection = ctx.host("host.selection.read", json!({"kind": "text"})).await?;
    let selection = selection.as_str().or(selection["text"].as_str()).unwrap_or_default();
    let words = selection.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '"' | '\''));
    let dates: Vec<NaiveDate> = words.filter(|w| w.len() == 10 && w.matches('/').count() == 2).filter_map(kit::date).take(10_000).collect();
    let first = *dates.iter().min().ok_or("Select one or more dates first, written like 31/12/2020")?;
    if let Some(late) = dates.iter().find(|date| **date > end) {
        return Err(format!("{} is after the end date {}", shown(*late), shown(end)));
    }
    let rates = rates(ui::text(arguments, "indexName"), first, end).await?;
    let mut known: BTreeMap<NaiveDate, String> = BTreeMap::new();
    let mut lines = Vec::with_capacity(dates.len());
    for date in dates {
        if let Some(line) = known.get(&date) {
            lines.push(line.clone());
            continue;
        }
        let line = brazilian(factor(date, end, &rates)?, 10);
        known.insert(date, line.clone());
        lines.push(line);
    }
    ui::checked(sdk::copy(ctx, &lines.join("\n")).await?, "Tezbar could not write to clipboard")?;
    Ok(sdk::no_view(&format!("Copied {} {}", lines.len(), if lines.len() == 1 { "factor" } else { "factors" })))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        "extension:run-command" if command == "get-adjustment-factors" => factors(ctx, &payload["argumentValues"]).await,
        "extension:run-command" => {
            *state = json!({"form": {"index": "433", "end": shown(Local::now().date_naive())}});
            Ok(form(state))
        }
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, data)) if verb == "copy" => {
                ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied to clipboard").await
            }
            Some((verb, again)) if verb == "calculate" => {
                if again.is_null() {
                    let sent = &payload["formValues"];
                    let field = |id: &str| ui::bounded(ui::text(sent, id), 200);
                    state["form"] = json!({"value": field("value"), "start": field("start"), "end": field("end"), "index": field("index")});
                }
                Ok(calculate(state).await)
            }
            _ => Ok(form(state)),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> NaiveDate {
        kit::date(text).unwrap()
    }

    fn table(rows: &[(i32, u32, f64)]) -> Rates {
        rows.iter().map(|(y, m, rate)| ((*y, *m), *rate)).collect()
    }

    fn close(value: f64, expected: f64) -> bool {
        (value / expected - 1.).abs() < 1e-12
    }

    #[test]
    fn factors_count_partial_months() {
        let rates = table(&[(2024, 1, 1.), (2024, 2, 2.), (2024, 3, 3.)]);
        let whole = factor(day("01/01/2024"), day("01/03/2024"), &rates).unwrap();
        assert!(close(whole, 1.01 * 1.02));
        let partial = factor(day("16/01/2024"), day("16/03/2024"), &rates).unwrap();
        assert!(close(partial, 1.01f64.powf(16. / 31.) * 1.02 * 1.03f64.powf(15. / 31.)));
        assert!(close(factor(day("05/02/2024"), day("15/02/2024"), &rates).unwrap(), 1.02f64.powf(10. / 29.)));
        assert_eq!(factor(day("05/02/2024"), day("05/02/2024"), &rates), Ok(1.));
        // April is not published yet; January 2023 never will be.
        assert!(close(factor(day("01/03/2024"), day("20/04/2024"), &rates).unwrap(), 1.03));
        assert!(factor(day("01/01/2023"), day("20/04/2024"), &rates).unwrap_err().contains("01/2023"));
        assert!(factor(day("01/01/2024"), day("20/03/2024"), &table(&[(2024, 1, 1.), (2024, 3, 1.)])).unwrap_err().contains("02/2024"));
    }

    #[test]
    fn old_money_is_converted() {
        for (date, divisor) in [
            ("12/02/1967", 1000f64.powi(5) * 2.75), ("13/02/1967", 1000f64.powi(4) * 2.75), ("27/02/1986", 1000f64.powi(4) * 2.75),
            ("15/01/1989", 1000f64.powi(3) * 2.75), ("16/01/1989", 1000f64.powi(2) * 2.75), ("31/07/1993", 1000f64.powi(2) * 2.75),
            ("01/08/1993", 2750.), ("30/06/1994", 2750.), ("01/07/1994", 1.),
        ] {
            assert_eq!(currency_reforms(day(date)), divisor, "{date}");
        }
    }

    #[test]
    fn answers_are_checked() {
        let good = json!([{"data": "01/10/2024", "valor": "0.56"}, {"data": "01/11/2024", "valor": -0.1}]);
        assert_eq!(parse(&good), Some(table(&[(2024, 10, 0.56), (2024, 11, -0.1)])));
        for bad in [json!({"error": "x"}), json!([{"data": "x", "valor": "1"}]), json!([{"data": "01/10/2024", "valor": "NaN"}]), json!([{"data": "01/10/2024"}])] {
            assert_eq!(parse(&bad), None);
        }
    }

    #[test]
    fn the_form_explains_its_errors() {
        let today = day("24/12/2026");
        let form = |value: &str, start: &str, end: &str| json!({"value": value, "start": start, "end": end, "index": "433"});
        let input = read(&form("R$ 1.234,56", "2020-01-31", "24/12/2026"), today).ok().unwrap();
        assert_eq!((input.value, input.start), (1234.56, day("31/01/2020")));
        assert_eq!(read(&form("1.000", "01/01/2020", "01/01/2021"), today).ok().unwrap().value, 1000.);
        let wrong = |form: Value| read(&form, today).err().unwrap();
        assert!(wrong(form("0", "", "25/12/2026")).as_object().unwrap().len() == 3);
        assert!(wrong(form("5", "02/01/2020", "01/01/2020"))["end"].as_str().unwrap().contains("before"));
        assert!(wrong(json!({}))["index"].is_string());
    }

    #[test]
    fn money_is_brazilian() {
        assert_eq!((reais(1234567.891), reais(-3.)), ("R$ 1.234.567,89".into(), "-R$ 3,00".into()));
    }
}
