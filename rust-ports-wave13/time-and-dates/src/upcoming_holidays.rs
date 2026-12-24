//! Upcoming Holidays: public holidays per country from Nager.Date, with countdowns.
use crate::{
    clock::{self, Now},
    kit,
};
use chrono::{Datelike, Months, NaiveDate};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};
use tokio::task::JoinSet;

const API: &str = "https://date.nager.at/api/v3";
const STORE: &str = "holidays";
const TITLE: &str = "Upcoming Holidays";
const RANGES: [(&str, &str); 5] = [
    ("next_1_month", "Next 1 month"),
    ("next_3_months", "Next 3 months"),
    ("next_6_months", "Next 6 months"),
    ("this_year", "This year"),
    ("next_year", "Next year"),
];
const DEFAULT_RANGE: &str = "next_3_months";

#[derive(Clone, Debug, PartialEq)]
struct Holiday {
    date: NaiveDate,
    name: String,
    local_name: String,
    everywhere: bool,
}

/// The last day a range covers. Months are clamped, so 31 August plus one is 30 September.
fn range_end(range: &str, today: NaiveDate) -> NaiveDate {
    let months = |n| today.checked_add_months(Months::new(n));
    let year_end = |year| NaiveDate::from_ymd_opt(year, 12, 31);
    match range {
        "next_1_month" => months(1),
        "next_6_months" => months(6),
        "this_year" => year_end(today.year()),
        "next_year" => year_end(today.year() + 1),
        _ => months(3),
    }
    .unwrap_or(today)
}

fn parse(data: &Value) -> Result<Vec<Holiday>, String> {
    let rows = data.as_array().ok_or("Nager.Date sent an answer in an unknown form")?;
    let line = |row: &Value, key: &str| ui::clean_line(ui::text(row, key), 200);
    Ok(rows
        .iter()
        .filter_map(|row| {
            Some(Holiday {
                // A calendar date without a zone: it is never converted.
                date: ui::text(row, "date").parse().ok()?,
                name: Some(line(row, "name")).filter(|name| !name.is_empty())?,
                local_name: line(row, "localName"),
                everywhere: row["global"] != false,
            })
        })
        .collect())
}

/// Sorted, with a holiday that several regions list separately shown once.
fn merge(mut holidays: Vec<Holiday>) -> Vec<Holiday> {
    holidays.sort_by(|a, b| (a.date, &a.name, !a.everywhere).cmp(&(b.date, &b.name, !b.everywhere)));
    holidays.dedup_by(|next, first| (next.date, &next.name) == (first.date, &first.name));
    holidays
}

fn markdown(holidays: &[Holiday], range: &str, today: NaiveDate) -> String {
    let end = range_end(range, today);
    let shown = holidays.iter().filter(|holiday| (today..=end).contains(&holiday.date));
    let parts: Vec<String> = shown
        .map(|holiday| {
            let days = holiday.date.signed_duration_since(today).num_days();
            let mut text = format!(
                "### {}\n\n{} ({})",
                ui::escape_markdown(&holiday.name),
                holiday.date.format("%A, %B %-d"),
                clock::days_away(days),
            );
            if !holiday.local_name.is_empty() && holiday.local_name != holiday.name {
                text.push_str(&format!("\n\n*{}*", ui::escape_markdown(&holiday.local_name)));
            }
            if !holiday.everywhere {
                text.push_str("\n\nOnly in some regions");
            }
            text
        })
        .collect();
    if parts.is_empty() {
        "No public holidays in this period.".into()
    } else {
        parts.join("\n\n")
    }
}

async fn fetch_year(code: &str, year: i32) -> Result<Value, String> {
    let reply = web::Request::get(format!("{API}/PublicHolidays/{year}/{code}")).send().await?;
    // The service answers so for years or countries it has no data about.
    if matches!(reply.status, 204 | 404) {
        return Ok(json!([]));
    }
    reply.success()?.json()
}

/// This year and the next as raw rows, or the reason there are none.
async fn fetch(code: String, year: i32) -> (String, Value) {
    let result = match tokio::join!(fetch_year(&code, year), fetch_year(&code, year + 1)) {
        (Ok(this), Ok(next)) => match (parse(&this), parse(&next)) {
            (Ok(_), Ok(_)) => json!({"years": [this, next]}),
            (Err(error), _) | (_, Err(error)) => json!({"error": error}),
        },
        (Err(error), _) | (_, Err(error)) => json!({"error": error}),
    };
    (code, result)
}

fn is_code(code: &str) -> bool {
    code.len() == 2 && code.bytes().all(|b| b.is_ascii_alphabetic())
}

/// Loads the countries that the session has not tried yet.
async fn load(state: &mut Value, codes: &[String], year: i32) {
    if state["year"] != year {
        state["year"] = json!(year);
        state["holidays"] = json!({});
    }
    let mut jobs = JoinSet::new();
    for code in codes.iter().filter(|code| is_code(code)) {
        if state["holidays"][code].is_null() {
            jobs.spawn(fetch(code.clone(), year));
        }
    }
    while let Some(result) = jobs.join_next().await {
        if let Ok((code, loaded)) = result {
            state["holidays"][code] = loaded;
        }
    }
}

struct Saved {
    pinned: Vec<String>,
    range: String,
}

async fn saved(ctx: &ExtensionContext) -> Result<Saved, String> {
    let range = kit::store(ctx, STORE).await?["range"].as_str().unwrap_or(DEFAULT_RANGE).to_owned();
    let range = if RANGES.iter().any(|(value, _)| *value == range) { range } else { DEFAULT_RANGE.into() };
    Ok(Saved { pinned: kit::load(ctx, STORE, "pinned").await?, range })
}

async fn countries(state: &mut Value) -> Result<Vec<(String, String)>, String> {
    if state["countries"].is_null() {
        let data = web::Request::get(format!("{API}/AvailableCountries")).json().await?;
        let rows = data.as_array().filter(|rows| !rows.is_empty()).ok_or("Nager.Date sent no countries")?;
        let list: Vec<[String; 2]> = rows
            .iter()
            .map(|row| [ui::text(row, "countryCode").to_owned(), ui::clean_line(ui::text(row, "name"), 200)])
            .filter(|[code, name]| is_code(code) && !name.is_empty())
            .collect();
        state["countries"] = json!(list);
    }
    serde_json::from_value(state["countries"].clone()).map_err(|_| "The list of countries is damaged".into())
}

fn country(view: &mut View, state: &Value, code: &str, name: &str, saved: &Saved, today: NaiveDate) -> Value {
    let loaded = &state["holidays"][code];
    let pinned = saved.pinned.iter().any(|pin| pin == code);
    let pin = if pinned {
        view.action("Unpin Country", "unpin", code)
    } else {
        view.action("Pin Country", "pin", code)
    };
    let (text, actions) = if let Some(years) = loaded["years"].as_array() {
        let holidays = merge(years.iter().filter_map(|year| parse(year).ok()).flatten().collect());
        (markdown(&holidays, &saved.range, today), vec![pin])
    } else if let Some(error) = loaded["error"].as_str() {
        let text = format!("### Could not load the holidays\n\n{}", ui::escape_markdown(error));
        (text, vec![view.action("Try Again", "load", code), pin])
    } else {
        ("Press Enter to load the holidays.".into(), vec![view.action("Show Holidays", "load", code), pin])
    };
    let mut item = ui::list_item(code, name, "", None, actions);
    item["props"]["icon"] = json!(kit::flag(code));
    item["props"]["keywords"] = json!([code]);
    item["children"] = json!([ui::node("List.Item.Detail", json!({"markdown": text}), vec![])]);
    item
}

async fn show(ctx: &ExtensionContext, state: &mut Value) -> Value {
    let saved = match saved(ctx).await {
        Ok(saved) => saved,
        Err(error) => {
            return kit::problem(View::default(), state, "Your pinned countries could not be loaded", &error, false)
        }
    };
    let countries = match countries(state).await {
        Ok(countries) => countries,
        Err(error) => {
            return kit::problem(View::default(), state, "The list of countries could not be loaded", &error, false)
        }
    };
    let today = Now::read().today();
    load(state, &saved.pinned, today.year()).await;
    let mut view = View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let (mut pinned, mut others) = (vec![], vec![]);
    for (code, name) in &countries {
        let row = country(&mut view, state, code, name, &saved, today);
        if saved.pinned.contains(code) {
            pinned.push(row);
        } else {
            others.push(row);
        }
    }
    let mut sections = vec![];
    for (title, rows) in [("Pinned Countries", pinned), ("Countries", others)] {
        if !rows.is_empty() {
            sections.push(ui::section(title, rows));
        }
    }
    let dropdown = view.dropdown("Period", &saved.range, "range", RANGES.into_iter());
    let root = json!({
        "searchBarPlaceholder": "Search countries",
        "isShowingDetail": true,
        "searchBarAccessory": dropdown,
        "actionIds": [refresh],
    });
    view.finish(state, TITLE, ui::node("List", root, sections))
}

pub async fn handle(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if !matches!(op, "extension:run-command" | "extension:invoke-action") {
        return Ok(sdk::unchanged());
    }
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    let code = data.as_str().unwrap_or_default().to_owned();
    match verb.as_str() {
        "load" => {
            state["holidays"][&code] = Value::Null;
            load(state, &[code], Now::read().today().year()).await;
        }
        "pin" | "unpin" => {
            kit::edit(ctx, STORE, "pinned", move |pinned: &mut Vec<String>| {
                pinned.retain(|pin| *pin != code);
                if verb == "pin" {
                    pinned.push(code);
                }
                Ok(())
            })
            .await?;
        }
        "range" => {
            let range = payload["formValues"]["value"].clone();
            kit::store(ctx, STORE).await?;
            sdk::update_store(ctx, STORE, move |store| {
                store["range"] = range;
                Ok(())
            })
            .await?;
        }
        "refresh" => {
            state["countries"] = Value::Null;
            state["year"] = Value::Null;
        }
        _ => {}
    }
    Ok(show(ctx, state).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> NaiveDate {
        text.parse().unwrap()
    }

    fn holiday(date: &str, name: &str) -> Holiday {
        Holiday { date: day(date), name: name.into(), local_name: String::new(), everywhere: true }
    }

    #[test]
    fn ranges_end_on_real_days() {
        for (range, today, end) in [
            ("next_1_month", "2026-01-31", "2026-02-28"),
            ("next_1_month", "2028-01-31", "2028-02-29"),
            ("next_3_months", "2026-11-30", "2027-02-28"),
            ("next_6_months", "2026-08-31", "2027-02-28"),
            ("this_year", "2026-12-31", "2026-12-31"),
            ("next_year", "2026-12-31", "2027-12-31"),
            ("unknown", "2026-05-15", "2026-08-15"),
        ] {
            assert_eq!(range_end(range, day(today)), day(end), "{range} from {today}");
        }
    }

    #[test]
    fn countdowns_cross_the_year_end_and_include_both_ends() {
        let list = [
            holiday("2026-12-30", "Past"),
            holiday("2026-12-31", "Eve"),
            holiday("2027-01-01", "New Year"),
            holiday("2027-01-31", "Last"),
            holiday("2027-02-01", "Late"),
        ];
        let text = markdown(&list, "next_1_month", day("2026-12-31"));
        assert!(text.contains("### Eve\n\nThursday, December 31 (today)"), "{text}");
        assert!(text.contains("### New Year\n\nFriday, January 1 (tomorrow)"), "{text}");
        assert!(text.contains("### Last\n\nSunday, January 31 (in 31 days)"), "{text}");
        assert!(!text.contains("Past") && !text.contains("Late"), "{text}");
        assert!(markdown(&list, "this_year", day("2027-06-01")).starts_with("No public holidays"));
    }

    #[test]
    fn countdowns_count_calendar_days_not_hours() {
        // Clocks go forward in between, so fewer than 48 hours separate the two midnights.
        let text = markdown(&[holiday("2026-03-30", "H")], "this_year", day("2026-03-28"));
        assert!(text.contains("(in 2 days)"), "{text}");
    }

    #[test]
    fn regional_entries_are_merged_and_bad_rows_skipped() {
        let rows = parse(&json!([
            {"date": "2026-11-02", "name": "Day *One*", "localName": "Tag", "global": false},
            {"date": "2026-11-02", "name": "Day *One*", "localName": "Tag", "global": true},
            {"date": "2026-11-02", "name": "Other", "global": false},
            {"date": "2026-02-30", "name": "Impossible"},
            {"name": "No date"}, 5,
        ]))
        .unwrap();
        let list = merge(rows);
        assert_eq!(list.len(), 2);
        assert!(list[0].everywhere && !list[1].everywhere);
        let text = markdown(&list, "this_year", day("2026-11-02"));
        assert!(text.contains("Day \\*One\\*") && text.contains("*Tag*"), "{text}");
        assert_eq!(text.matches("Only in some regions").count(), 1);
        assert!(parse(&json!({"title": "error"})).is_err());
    }
}
