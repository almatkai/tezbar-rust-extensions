//! Treasury: the balance over time, what it earned, and its activity.
use super::api::{self, Login, Mercury, Refusal};
use crate::kit::{self, text, Fact, Fault, Page, Row, View};
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::{Datelike, Days, Local, Months, NaiveDate};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use tezbar_port_kit::ui;

const RANGES: [(&str, &str); 6] = [("7d", "Last 7 Days"), ("30d", "Last 30 Days"), ("3m", "Last 3 Months"), ("1y", "Last Year"), ("ytd", "Year to Date"), ("all", "All Time")];

/// Money put in or taken out. It is no return.
const FLOWS: [&str; 6] = ["depositComplete", "depositReturned", "withdrawalPosted", "withdrawalReturned", "sweepInPosted", "sweepOutPosted"];

fn slim(row: &Value) -> Value {
    let details = &row["details"];
    let fund = [text(row, "security"), text(details, "security")].into_iter().find(|id| !id.is_empty()).unwrap_or_default();
    json!({
        "id": kit::id(&row["id"]), "type": row["type"], "text": ui::clean_line(text(row, "description"), 500), "amount": api::cents(&row["amount"]),
        "day": text(row, "canonicalDay").get(..10), "balance": api::cents(&row["balance"]), "fund": api::fund(fund), "trade": details["tradeAction"],
    })
}

/// All entries, the newest first.
async fn entries(mercury: Mercury, login: &Login, id: &str) -> Result<Vec<Value>, Refusal> {
    let (mut all, mut cursor) = (vec![], String::new());
    for _ in 0..50 {
        let more = if cursor.is_empty() { String::new() } else { format!("&cursor={}", api::segment(&cursor)) };
        let answer = mercury.get(&login.token, &format!("/treasury/{}/transactions?limit=1000&order=desc{more}", api::segment(id))).await?;
        let Some(rows) = answer["transactions"].as_array() else { return Err(Refusal::new(0, "Mercury sent something unexpected. Try again later.")) };
        all.extend(rows.iter().map(slim));
        let next = kit::id(&answer["cursor"]);
        if next.is_empty() || next == cursor {
            break;
        }
        cursor = next;
    }
    Ok(all)
}

pub async fn load(mercury: Mercury, logins: &[Login], screen: &mut Value) -> Result<(), Fault> {
    if kit::still_there(screen) {
        return Ok(());
    }
    let login = logins.first().ok_or("This Mercury account was removed from Tezbar")?;
    let (rows, failures) = match entries(mercury, login, text(&screen["account"], "id")).await {
        Ok(rows) => (rows, vec![]),
        Err(refusal) => (vec![], vec![refusal.json(login, "the Treasury history")]),
    };
    kit::set(screen, "rows", Value::Array(rows));
    kit::set(screen, "failures", Value::Array(failures));
    Ok(())
}

/// Puts the names of funds in the place of their numbers, as in "Dividend posted: cusip:1 (Fund)".
fn readable(raw: &str, funds: &Value) -> String {
    let (mut out, mut rest) = (String::new(), raw);
    while let Some(start) = rest.to_ascii_lowercase().find("cusip:") {
        out.push_str(rest.get(..start).unwrap_or_default());
        let after = rest.get(start + 6..).unwrap_or_default();
        let end = after.find(|sign: char| !sign.is_ascii_alphanumeric()).unwrap_or(after.len());
        let (id, tail) = after.split_at(end);
        let named = tail.trim_start().strip_prefix('(').and_then(|inner| inner.split_once(')')).filter(|(name, _)| !name.is_empty());
        match named {
            Some((name, tail)) => {
                out.push_str(name);
                rest = tail;
            }
            None => {
                out.push_str(funds[id].as_str().unwrap_or(id));
                rest = tail;
            }
        }
    }
    out + rest
}

#[derive(Debug, PartialEq)]
struct Described {
    title: String,
    fund: String,
    /// None for a trade inside Treasury: no money comes in or goes out.
    colour: Option<&'static str>,
    valuation: bool,
}

fn number(row: &Value, name: &str) -> i64 {
    row[name].as_i64().unwrap_or(0)
}

fn describe(row: &Value, funds: &Value) -> Described {
    let (kind, id, raw) = (text(row, "type"), text(row, "fund"), text(row, "text"));
    let fund = funds[id].as_str().unwrap_or(id).to_owned();
    let sign = if number(row, "amount") < 0 { "red" } else { "green" };
    // A description that only repeats the type says less than the words here.
    let own = !raw.is_empty() && !raw.eq_ignore_ascii_case(&api::words(kind));
    let title = |other: String| if own { readable(raw, funds) } else { other };
    let entry = |title: String, fund: &str, colour| Described { title, fund: fund.into(), colour, valuation: false };
    let of = |what: &str| if fund.is_empty() { what.to_owned() } else { format!("{what} {fund}") };
    match kind {
        "valuationChangePosted" => Described { valuation: true, ..entry("Valuation Change".into(), &fund, Some(sign)) },
        "dividendPosted" | "dividendReinvestmentPosted" => entry(if fund.is_empty() { "Dividend".into() } else { of("Dividend from") }, "", Some(sign)),
        "mercuryFeeRefunded" => entry("Advisory Fee Refunded".into(), "", Some(sign)),
        _ if kind.starts_with("mercuryFee") => entry("Advisory Fee".into(), "", Some(sign)),
        _ if kind == "mutualFundTradePosted" || kind.ends_with("OrderSettled") => {
            let sold = text(row, "trade").to_lowercase().starts_with('s');
            entry(title(of(if sold { "Sold" } else { "Bought" })), "", None)
        }
        _ if kind.ends_with("Returned") || ["Failed", "Canceled", "Cancelled", "Rejected"].iter().any(|word| kind.contains(word)) => entry(title(api::words(kind)), &fund, Some("secondaryText")),
        _ => {
            let name = match kind {
                "depositComplete" => "Deposit".into(),
                "withdrawalPosted" => "Withdrawal".into(),
                "interestPosted" => "Interest".into(),
                "sweepInPosted" => "Swept In".into(),
                "sweepOutPosted" => "Swept Out".into(),
                "mercuryCreditPosted" => "Mercury Credit".into(),
                other => api::words(other),
            };
            entry(title(name), &fund, Some(sign))
        }
    }
}

#[derive(Debug, Default, PartialEq)]
struct Series {
    days: Vec<NaiveDate>,
    /// The balance at the end of each day.
    balances: Vec<i64>,
    /// Everything put in until each day, less what was taken out.
    deposits: Vec<i64>,
    returns: i64,
    /// In hundredths of a percent.
    percent: Option<i64>,
    dividends: i64,
    fees: i64,
}

fn start_of(range: &str, first: NaiveDate, today: NaiveDate) -> NaiveDate {
    let start = match range {
        "7d" => today.checked_sub_days(Days::new(6)),
        "30d" => today.checked_sub_days(Days::new(29)),
        "1y" => today.checked_sub_months(Months::new(12)),
        "ytd" => NaiveDate::from_ymd_opt(today.year(), 1, 1),
        "all" => None,
        _ => today.checked_sub_months(Months::new(3)),
    };
    start.unwrap_or(first).max(first)
}

/// What happened in a range. Days without an entry keep the balance of the day before.
fn series(rows: &[Value], range: &str, today: NaiveDate) -> Option<Series> {
    let (mut closing, mut flows) = (BTreeMap::new(), BTreeMap::new());
    let dated: Vec<(NaiveDate, &Value)> = rows.iter().filter_map(|row| Some((api::day(text(row, "day"))?, row))).collect();
    for (day, row) in &dated {
        // The first entry of a day is its last one, so it has the balance at the end.
        closing.entry(*day).or_insert(number(row, "balance"));
        if FLOWS.contains(&text(row, "type")) {
            let flow = flows.entry(*day).or_insert(0i64);
            *flow = flow.saturating_add(number(row, "amount"));
        }
    }
    // Mercury's day can be one ahead of the user's evening.
    let today = today.max(*closing.keys().next_back()?);
    let oldest = today.checked_sub_months(Months::new(480))?;
    let first = (*closing.keys().next()?).max(oldest);
    let start = start_of(range, first, today);
    let mut out = Series::default();
    let (mut balance, mut deposited) = (0i64, 0i64);
    let mut before = (0i64, 0i64);
    for day in first.iter_days().take_while(|day| *day <= today) {
        if day == start {
            before = (balance, deposited);
        }
        balance = closing.get(&day).copied().unwrap_or(balance);
        deposited = deposited.saturating_add(flows.get(&day).copied().unwrap_or(0));
        if day >= start {
            out.days.push(day);
            out.balances.push(balance);
            out.deposits.push(deposited);
        }
    }
    let flow = deposited.saturating_sub(before.1);
    out.returns = balance.saturating_sub(before.0).saturating_sub(flow);
    let invested = i128::from(before.0) + i128::from(flow.max(0));
    if invested > 0 {
        out.percent = i64::try_from(i128::from(out.returns) * 10_000 / invested).ok();
    }
    for (_, row) in dated.iter().filter(|(day, _)| *day >= start) {
        match text(row, "type") {
            "dividendPosted" => out.dividends = out.dividends.saturating_add(number(row, "amount")),
            "mercuryFeePosted" => out.fees = out.fees.saturating_add(number(row, "amount").saturating_abs()),
            _ => {}
        }
    }
    Some(out)
}

/// The balance as a line, what was put in as a dashed one. All points are whole numbers.
fn chart(series: &Series) -> String {
    const WIDTH: i128 = 6400;
    const HEIGHT: i128 = 2200;
    let count = series.balances.len().min(640);
    if count < 2 {
        return String::new();
    }
    let pick = |index: usize| index * (series.balances.len() - 1) / (count - 1);
    let points = |values: &[i64]| -> Vec<i128> { (0..count).filter_map(|index| values.get(pick(index))).map(|value| i128::from(*value)).collect() };
    let (balances, deposits) = (points(&series.balances), points(&series.deposits));
    let all = || balances.iter().chain(&deposits).copied();
    let (low, high) = (all().min().unwrap_or(0), all().max().unwrap_or(0));
    let room = ((high - low) * 12 / 100).max(100);
    let (low, high) = (low - room, high + room);
    let last = i128::try_from(count - 1).unwrap_or(1);
    let x = |index: usize| i128::try_from(index).unwrap_or(0) * WIDTH / last;
    let y = |value: i128| (high - value) * HEIGHT / (high - low);
    let line: Vec<String> = balances.iter().enumerate().map(|(index, value)| format!("{},{}", x(index), y(*value))).collect();
    let line = line.join(" ");
    let steps: String = deposits.iter().enumerate().map(|(index, value)| if index == 0 { format!("M0 {}", y(*value)) } else { format!("H{}V{}", x(index), y(*value)) }).collect();
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"640\" height=\"220\" viewBox=\"0 0 {WIDTH} {HEIGHT}\">\
         <polygon points=\"0,{HEIGHT} {line} {WIDTH},{HEIGHT}\" fill=\"#6B7BD6\" fill-opacity=\"0.16\"/>\
         <path d=\"{steps}\" fill=\"none\" stroke=\"#8A8D96\" stroke-width=\"12\" stroke-dasharray=\"45 40\"/>\
         <polyline points=\"{line}\" fill=\"none\" stroke=\"#6B7BD6\" stroke-width=\"22\" stroke-linejoin=\"round\"/></svg>"
    )
}

/// "+$12.00 (1.25%)".
fn earned(series: &Series) -> String {
    let percent = series.percent.map(|percent| format!(" ({}{}.{:02}%)", if percent < 0 { "−" } else { "" }, percent.unsigned_abs() / 100, percent.unsigned_abs() % 100));
    api::signed(series.returns) + &percent.unwrap_or_default()
}

fn short(day: Option<NaiveDate>) -> String {
    day.map(|day| day.format("%b %-d, %Y").to_string()).unwrap_or_default()
}

pub fn page(screen: &Value, view: &mut View) -> Page {
    let (account, choices) = (&screen["account"], &screen["choices"]);
    let (rows, funds) = (kit::array(&screen["rows"]), &account["funds"]);
    let balance = api::dollars(number(account, "balance"));
    let (range, title) = RANGES.into_iter().find(|(value, _)| *value == text(choices, "range")).unwrap_or(("3m", "Last 3 Months"));
    let series = series(rows, range, Local::now().date_naive());
    let beside = choices["treasurySidebar"] != false;
    let mut actions = vec![];
    let mut markdown = format!("## {balance}\n\n");
    let mut facts = vec![];
    if let Some(series) = &series {
        let arrow = if series.returns < 0 { "↘" } else { "↗" };
        let picture = STANDARD.encode(chart(series));
        markdown += &format!("**{arrow} {}** earned · {title}\n\n![Balance](data:image/svg+xml;base64,{picture})\n\n", earned(series));
        markdown += &format!("{} – {}. The dashed line is what you put in; the gap above it is what it earned.\n\n", short(series.days.first().copied()), short(series.days.last().copied()));
        let recent: Vec<String> = rows.iter().map(|row| (row, describe(row, funds))).filter(|(_, entry)| !entry.valuation).take(8).map(|(row, entry)| {
            let day = api::day(text(row, "day")).map(|day| day.format("%b %-d").to_string()).unwrap_or_default();
            format!("| {day} | {} | {} |", super::export::cell(&entry.title), if entry.colour.is_some() { api::signed(number(row, "amount")) } else { String::new() })
        }).collect();
        if !recent.is_empty() {
            markdown += &format!("### Recent Activity\n\n| | | |\n|---|---|---:|\n{}\n", recent.join("\n"));
        }
        if beside {
            let names = funds.as_object().into_iter().flatten().take(30).filter_map(|(_, name)| Some((name.as_str()?.to_owned(), "blue"))).collect();
            facts = vec![
                Fact::Label("Balance", balance.clone()),
                Fact::Tags("Returns", vec![(earned(series), if series.returns < 0 { "red" } else { "green" })]),
                Fact::Label("Range", title.into()),
                Fact::Label("Dividends", api::dollars(series.dividends)),
                Fact::Label("Advisory Fees", api::dollars(series.fees)),
                Fact::Line,
                Fact::Label("Put In, Net", api::dollars(series.deposits.last().copied().unwrap_or(0))),
                Fact::Tags("Funds", names),
            ];
        }
    } else if let Some(failure) = kit::array(&screen["failures"]).first() {
        markdown += &format!("**The Treasury history could not be loaded.** {}", ui::escape_markdown(text(failure, "message")));
        actions.push(if failure["auth"] == true { view.action("Update Token", "push", super::form(text(failure, "login"), text(failure, "name"))) } else { view.action("Try Again", "refresh", Value::Null) });
    } else {
        markdown += "No Treasury history yet.";
    }
    actions.push(view.action("View All Activity", "push", json!({"kind": "activity", "server": true, "login": screen["login"], "account": account, "name": screen["name"]})));
    for (value, name) in RANGES {
        let name = if value == range { format!("{name} ✓") } else { name.to_owned() };
        actions.push(view.action(&format!("Show {name}"), "range", value));
    }
    actions.push(view.action(if beside { "Hide Sidebar" } else { "Show Sidebar" }, "treasury-sidebar", Value::Null));
    kit::key(view, "i");
    actions.push(kit::copy(view, "Copy Balance", &balance, "Copied Balance"));
    actions.push(kit::refresh(view));
    Page::new(format!("Treasury · {}", text(screen, "name")), kit::detail(&markdown, facts, actions))
}

/// Every entry. The daily changes in value outnumber all others, so they are hidden at first.
pub fn activity(screen: &Value, view: &mut View) -> Page {
    let funds = &screen["account"]["funds"];
    let all = text(&screen["choices"], "activity") == "all";
    let menu = view.dropdown("Show", if all { "all" } else { "activity" }, "activity-filter", [("activity", "Activity"), ("all", "Including Valuation Changes")].into_iter());
    let query = text(screen, "query");
    let found: Vec<(&Value, Described)> = kit::array(&screen["rows"])
        .iter()
        .map(|row| (row, describe(row, funds)))
        .filter(|(row, entry)| (all || !entry.valuation) && kit::matches(query, &[&entry.title, &entry.fund, text(row, "text"), text(row, "type")]))
        .collect();
    let mut props = kit::searched(screen, "Search Treasury activity", found.len());
    props["searchBarAccessory"] = menu;
    let mut children = super::failures(kit::array(&screen["failures"]), view);
    let refresh = kit::refresh(view);
    if found.is_empty() && children.is_empty() {
        children.push(ui::empty("List.EmptyView", if query.is_empty() { "No Treasury Activity Yet" } else { "Nothing Found" }, "Deposits, dividends and fees appear here.", std::slice::from_ref(&refresh)));
    }
    let today = Local::now().date_naive();
    let mut days: Vec<(String, Vec<Value>)> = vec![];
    for (index, (row, entry)) in found.into_iter().take(kit::limit(screen)).enumerate() {
        let sum = api::signed(number(row, "amount"));
        let actions = vec![kit::copy(view, "Copy Amount", &sum, "Copied Amount"), kit::copy(view, "Copy Description", text(row, "text"), "Copied Description"), refresh.clone()];
        let colour = entry.colour.unwrap_or("secondaryText");
        let accessories = vec![kit::tag(sum, colour), kit::note(format!("Balance {}", api::dollars(number(row, "balance"))))];
        let sign = if entry.colour.is_none() { "⇄" } else if number(row, "amount") < 0 { "↓" } else { "↑" };
        let item = Row { id: &format!("{index}-{}", text(row, "id")), title: &entry.title, subtitle: &entry.fund, icon: kit::glyph(sign, colour), accessories, actions, ..Row::default() }.build();
        let title = api::heading(api::day(text(row, "day")), today);
        match days.last_mut().filter(|(last, _)| *last == title) {
            Some((_, items)) => items.push(item),
            None => days.push((title, vec![item])),
        }
    }
    children.extend(days.into_iter().map(|(title, items)| ui::section(&title, items)));
    Page::new(format!("Treasury Activity · {}", text(screen, "name")), kit::list(children, props))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(raw: &str) -> NaiveDate {
        raw.parse().unwrap()
    }

    fn rows() -> Vec<Value> {
        let row = |day: &str, kind: &str, amount: i64, balance: i64| json!({"day": day, "type": kind, "amount": amount, "balance": balance});
        vec![
            row("2026-03-05", "valuationChangePosted", -50, 150_450),
            row("2026-03-05", "dividendPosted", 500, 150_500),
            row("2026-03-03", "mercuryFeePosted", -100, 150_000),
            row("2026-03-02", "depositComplete", 50_000, 150_100),
            row("2026-03-01", "interestPosted", 100, 100_100),
            row("2026-02-20", "depositComplete", 100_000, 100_000),
        ]
    }

    #[test]
    fn returns_leave_out_what_was_put_in() {
        let all = series(&rows(), "all", day("2026-03-06")).unwrap();
        assert_eq!((all.days.len(), all.returns, all.percent, all.dividends, all.fees), (15, 450, Some(30), 500, 100));
        assert_eq!((all.balances[0], all.balances[8], all.balances.last()), (100_000, 100_000, Some(&150_450)));
        let week = series(&rows(), "7d", day("2026-03-06")).unwrap();
        assert_eq!((week.days.first(), week.returns, week.deposits.last()), (Some(&day("2026-02-28")), 450, Some(&150_000)));
        assert_eq!(earned(&week), "+$4.50 (0.30%)");
        let one = series(&rows(), "7d", day("2026-03-04")).unwrap();
        assert_eq!(one.days.last(), Some(&day("2026-03-05")));
        assert!(series(&[], "all", day("2026-03-06")).is_none() && series(&[json!({"day": "x"})], "all", day("2026-03-06")).is_none());
    }

    #[test]
    fn ranges_stay_in_the_calendar() {
        let first = day("2020-01-01");
        assert_eq!((start_of("3m", first, day("2026-05-31")), start_of("1y", first, day("2024-02-29")), start_of("ytd", first, day("2026-05-31"))), (day("2026-02-28"), day("2023-02-28"), day("2026-01-01")));
        assert_eq!(start_of("1y", day("2026-05-01"), day("2026-05-31")), day("2026-05-01"));
    }

    #[test]
    fn the_chart_has_whole_points() {
        let picture = chart(&series(&rows(), "all", day("2026-03-06")).unwrap());
        assert!(picture.starts_with("<svg") && picture.contains("6400,") && !picture.contains("-0"), "{picture}");
        assert_eq!(chart(&Series::default()), "");
        let long = Series { balances: vec![5; 10_000], deposits: vec![-5; 10_000], ..Series::default() };
        assert!(chart(&long).len() < 40_000);
    }

    #[test]
    fn entries_get_readable_titles() {
        let funds = json!({"12A": "Money Fund"});
        let text = |raw: &str| readable(raw, &funds);
        assert_eq!([text("Dividend: cusip:12A (Fund 😀)"), text("Кэш CUSIP:12A!"), text("cusip:9"), text("cusip:")], ["Dividend: Fund 😀", "Кэш Money Fund!", "9", ""]);
        let entry = |value: Value| describe(&slim(&value), &funds);
        assert_eq!(entry(json!({"type": "dividendPosted", "amount": 1, "security": "cusip:12A"})).title, "Dividend from Money Fund");
        let trade = entry(json!({"type": "mutualFundTradePosted", "details": {"security": "12A", "tradeAction": "SELL"}}));
        assert_eq!((trade.title.as_str(), trade.colour), ("Sold Money Fund", None));
        assert_eq!(entry(json!({"type": "interestPosted", "description": "Interest posted"})).title, "Interest");
        assert_eq!(entry(json!({"type": "depositComplete", "description": "From Ann"})).title, "From Ann");
        assert!(entry(json!({"type": "valuationChangePosted"})).valuation && entry(json!(null)).title.is_empty());
        assert_eq!(entry(json!({"type": "depositReturned"})).colour, Some("secondaryText"));
    }
}
