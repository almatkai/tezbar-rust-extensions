//! Working time, which the Jira plugin "Tempo Timesheets" keeps.
use super::api::{self, Site, Trouble};
use super::jira;
use super::{panel, panel_action};
use crate::kit::{self, array, text, After, Choice, Fault, Page, Row, View};
use chrono::{Datelike, Local, NaiveDate, TimeDelta};
use reqwest::Method;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use tezbar_extension_sdk::{encode_component, ExtensionContext};
use tezbar_port_kit::ui;

const WORKLOGS: &str = "/rest/tempo-timesheets/4/worklogs";
const RANGES: [(&str, &str); 3] = [("daily", "Today"), ("weekly", "This Week"), ("monthly", "This Month")];
const WEEK: &str = "weekly";
const FORMAT: &str = "Write a time such as 30m, 1h or 1h 30m";
/// The remaining time is worked out here only as long as the field stays empty.
const AUTOMATIC: &str = "Left empty, the time you worked is taken off";

/// The seconds of `1h 30m`, `30m`, `1.5` (hours) or `1h 30`.
fn seconds(input: &str) -> Option<u64> {
    let input = input.to_lowercase();
    let mut rest = input.trim();
    let (mut hours, mut minutes) = (None, None);
    while !rest.is_empty() {
        let end = rest.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(rest.len());
        let (number, after) = rest.split_at(end);
        if !number.starts_with(|c: char| c.is_ascii_digit()) || !number.ends_with(|c: char| c.is_ascii_digit()) {
            return None;
        }
        let number: f64 = number.parse().ok()?;
        let after = after.trim_start();
        let place = match after.chars().next() {
            Some('h') => &mut hours,
            Some('m') => &mut minutes,
            // A last number without a unit: hours alone, minutes after hours.
            None if hours.is_none() && minutes.is_none() => &mut hours,
            None if minutes.is_none() => &mut minutes,
            _ => return None,
        };
        if place.replace(number).is_some() {
            return None;
        }
        rest = after.get(1..).unwrap_or_default().trim_start();
    }
    if hours.is_none() && minutes.is_none() {
        return None;
    }
    let total = hours.unwrap_or_default() * 60.0 + minutes.unwrap_or_default();
    (total < 6_000_000.0).then(|| total.round() as u64 * 60)
}

fn duration(seconds: u64) -> String {
    match (seconds / 3600, seconds % 3600 / 60) {
        (0, 0) => "0h".into(),
        (0, minutes) => format!("{minutes}m"),
        (hours, 0) => format!("{hours}h"),
        (hours, minutes) => format!("{hours}h {minutes}m"),
    }
}

/// The first and the last day of a range that ends today. A week starts on Sunday.
fn range(kind: &str, today: NaiveDate) -> [String; 2] {
    let from = match kind {
        "daily" => today,
        "monthly" => today - TimeDelta::days(i64::from(today.day0())),
        _ => today - TimeDelta::days(i64::from(today.weekday().num_days_from_sunday())),
    };
    [from, today].map(|day| day.format("%Y-%m-%d").to_string())
}

/// The day of `2026-11-10 00:00:00.000`
fn day(raw: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(raw.get(..10)?, "%Y-%m-%d").ok()
}

/// The hours of a working day, with at most one decimal.
fn hours(payload: &Value) -> String {
    let raw = kit::pref(payload, "jiraWorkingHoursPerDay");
    let digits = |part: &str| !part.is_empty() && part.len() < 6 && part.bytes().all(|b| b.is_ascii_digit());
    let fine = match raw.split_once('.') {
        Some((whole, tenths)) => digits(whole) && digits(tenths) && tenths.len() == 1,
        None => digits(&raw),
    };
    if fine { raw } else { "8".into() }
}

fn tempo(trouble: Trouble) -> Fault {
    if trouble.status == 404 {
        return Fault::titled("Worklogs Not Available", "The Jira server did not know this request. Worklogs need the plugin Tempo Timesheets on the server; ask its administrator.");
    }
    trouble.fault
}

pub async fn load_list(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
    let site = Site::jira(payload)?;
    if screen["range"].is_null() {
        screen["range"] = json!(kit::remembered(ctx, "range").await.unwrap_or_else(|| WEEK.into()));
    }
    screen["hours"] = json!(hours(payload));
    screen["rows"] = json!([]);
    let me = site.get("/rest/api/2/myself", &[]).await?;
    let key = me["key"].as_str().ok_or("Jira did not say who the token belongs to.")?;
    let [from, to] = range(text(screen, "range"), Local::now().date_naive());
    let answer = site.ask(&format!("{WORKLOGS}/search"), json!({"from": from, "to": to, "worker": [key]})).await.map_err(tempo)?;
    let mut rows: Vec<Value> = api::rows(&answer, "")?
        .iter()
        .map(|log| {
            let issue = &log["issue"];
            json!({
                "id": api::id(&log["tempoWorklogId"]), "log": api::id(&log["originId"]), "key": issue["key"], "title": issue["summary"], "type": issue["issueType"],
                "seconds": log["timeSpentSeconds"], "comment": log["comment"], "started": log["started"],
                "url": site.link(&format!("/browse/{}", encode_component(text(issue, "key")))),
            })
        })
        .collect();
    // The newest day first, and the first work of a day on top.
    rows.sort_by(|a, b| {
        let (a, b) = (text(a, "started"), text(b, "started"));
        day(b).cmp(&day(a)).then_with(|| a.cmp(b))
    });
    screen["rows"] = rows.into();
    Ok(())
}

fn log_row(screen: &Value, row: &Value, view: &mut View) -> Value {
    let (key, comment) = (text(row, "key"), text(row, "comment"));
    let mut actions = vec![view.action("Open in Browser", "open", text(row, "url"))];
    actions.push(view.action("Create Worklog", "push", json!({"kind": "worklog", "key": key})));
    kit::key(view, "n");
    actions.push(view.action("Edit Worklog", "push", json!({"kind": "worklog", "key": key, "log": row["log"]})));
    kit::key(view, "e");
    let mut keys: Vec<&str> = vec![];
    for row in array(&screen["rows"]) {
        if !keys.contains(&text(row, "key")) {
            keys.push(text(row, "key"));
        }
    }
    actions.push(kit::copy(view, "Copy JQL", &format!("issuekey in ({})", keys.join(", ")), "Query Copied"));
    actions.push(panel_action(view, screen));
    actions.push(kit::refresh(view));
    let spent = duration(row["seconds"].as_u64().unwrap_or_default());
    let accessories = vec![kit::tag(spent.as_str(), "blue")];
    let mut item = Row { id: text(row, "id"), title: text(row, "title"), subtitle: key, icon: jira::type_icon(text(row, "type")), accessories, actions }.build();
    let comment = if comment.trim().is_empty() { "No comment" } else { comment };
    let facts = [("Key", key.to_owned()), ("Type", text(row, "type").to_owned()), ("Logged", spent), ("Comment", comment.to_owned())];
    panel(screen, &mut item, text(row, "title"), &facts);
    item
}

pub fn draw_list(screen: &Value, view: &mut View) -> Page {
    let words = |row: &Value| {
        let date = day(text(row, "started")).map(|d| d.format("%Y-%m-%d %-d %a %A %b").to_string()).unwrap_or_default();
        format!("{} {} {date}", text(row, "title"), text(row, "key"))
    };
    let (found, more) = kit::matching(screen, words);
    let mut spent: BTreeMap<Option<NaiveDate>, u64> = BTreeMap::new();
    for row in array(&screen["rows"]) {
        let sum = spent.entry(day(text(row, "started"))).or_default();
        *sum = sum.saturating_add(row["seconds"].as_u64().unwrap_or_default());
    }
    let mut children: Vec<Value> = vec![];
    let mut start = 0;
    while let Some(first) = found.get(start) {
        let date = day(text(first, "started"));
        let group = found[start..].iter().take_while(|row| day(text(row, "started")) == date);
        let rows: Vec<Value> = group.map(|row| log_row(screen, row, view)).collect();
        start += rows.len();
        let title = date.map_or_else(|| "Unknown Date".to_owned(), |d| d.format("%-d/%b/%Y").to_string());
        let sum = duration(spent.get(&date).copied().unwrap_or_default());
        children.push(ui::section(&format!("{title} · {sum} of {}h", text(screen, "hours")), rows));
    }
    let details = screen["panel"] == true && !children.is_empty();
    if children.is_empty() {
        let none = array(&screen["rows"]).is_empty();
        let (title, message) = if none { ("No Worklogs", "You have not logged any work in this time.") } else { ("No Results", "No worklog has these words.") };
        children.push(ui::empty("List.EmptyView", title, message, &[kit::refresh(view)]));
    }
    let mut props = kit::searched("Filter by summary, key or date", screen, more);
    props["isShowingDetail"] = json!(details);
    Page::new("Worklog View", kit::list(children, props))
}

/// The dropdown of the time ranges.
pub fn ranges(screen: &Value, view: &mut View) -> Value {
    let selected = RANGES.iter().find(|(value, _)| screen["range"] == *value).map_or(WEEK, |(value, _)| value);
    Choice { tooltip: "Time Range", key: "range", selected, reload: true, keep: Some("range") }.build(view, &kit::options(&RANGES))
}

pub async fn load_form(payload: &Value, screen: &mut Value) -> Result<(), Fault> {
    let site = Site::jira(payload)?;
    let path = jira::issue_path(text(screen, "key"));
    let log = screen["log"].as_str().map(|id| format!("{WORKLOGS}/{}", encode_component(id)));
    let old = async {
        match &log {
            Some(path) => site.get(path, &[]).await.map(Some),
            None => Ok(None),
        }
    };
    let (issue, me, old) = tokio::join!(site.get(&path, &[]), site.get("/rest/api/2/myself", &[]), old);
    let (issue, old) = (issue?, old.map_err(tempo)?);
    let me = me?;
    if me["key"].as_str().is_none_or(str::is_empty) {
        return Err("Jira did not say who the token belongs to.".into());
    }
    screen["issue"] = jira::summary(&issue, Ok(me));
    screen["old"] = old.as_ref().map_or(Value::Null, |log| {
        let spent = log["timeSpentSeconds"].as_u64().unwrap_or_default();
        json!({"day": day(text(log, "started")).map(|d| d.to_string()), "spent": spent, "comment": log["comment"]})
    });
    // What remains without this worklog.
    screen["before"] = match &old {
        Some(log) => json!(log["issue"]["estimatedRemainingSeconds"].as_u64().unwrap_or_default().saturating_add(log["timeSpentSeconds"].as_u64().unwrap_or_default())),
        None => screen["issue"]["remaining"].clone(),
    };
    Ok(())
}

pub fn draw_form(screen: &Value, view: &mut View) -> Page {
    let (issue, old) = (&screen["issue"], &screen["old"]);
    let mut fields = jira::describe(issue);
    for (title, field) in [("Original Estimate", "estimated"), ("Logged So Far", "logged")] {
        if !text(issue, field).is_empty() {
            fields.push(kit::describe(title, text(issue, field)));
        }
    }
    let today = Local::now().format("%Y-%m-%d").to_string();
    let spent = old["spent"].as_u64().map(duration).unwrap_or_default();
    fields.push(kit::field("DatePicker", "day", "Date", screen, json!(old["day"].as_str().unwrap_or(&today)), json!({"type": "date"})));
    fields.push(kit::field("TextField", "spent", "Worked", screen, json!(spent), json!({"placeholder": "30m, 1h or 1h 30m"})));
    fields.push(kit::field("TextArea", "comment", "Description", screen, json!(text(old, "comment")), json!({"placeholder": "What did you work on?"})));
    if let Some(before) = screen["before"].as_u64() {
        let title = if old.is_null() { "Remaining Now" } else { "Remaining Without This Worklog" };
        fields.push(kit::describe(title, &duration(before)));
    }
    fields.push(kit::field("TextField", "remaining", "Remaining Estimate", screen, json!(""), json!({"placeholder": AUTOMATIC})));
    let actions = vec![view.submit(if old.is_null() { "Create Worklog" } else { "Save Worklog" }, "log-work", Value::Null)];
    Page::new(if old.is_null() { "Create Worklog" } else { "Edit Worklog" }, kit::form(fields, actions))
}

pub async fn submit(payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let mut errors = vec![];
    // A date picker may also send a time.
    let date = day(kit::entry(payload, "day"));
    if date.is_none() {
        errors.push(("day", "Choose a date".to_owned()));
    }
    let spent = seconds(kit::entry(payload, "spent"));
    match spent {
        None => errors.push(("spent", FORMAT.to_owned())),
        Some(0) => errors.push(("spent", "The time must be longer than 0".to_owned())),
        Some(_) => {}
    }
    let left = kit::entry(payload, "remaining");
    let left = if left.is_empty() { None } else { Some(seconds(left)) };
    if left == Some(None) {
        errors.push(("remaining", FORMAT.to_owned()));
    }
    let (Some(date), Some(spent), true) = (date, spent, errors.is_empty()) else {
        return Err(kit::invalid(screen, payload, &errors));
    };
    kit::typed(screen, payload);
    let remaining = left.flatten().or_else(|| screen["before"].as_u64().map(|before| before.saturating_sub(spent)));
    let issue = &screen["issue"];
    let mut body = json!({
        "originTaskId": issue["id"], "started": date.to_string(), "comment": kit::entry(payload, "comment"),
        "timeSpentSeconds": spent, "remainingEstimate": remaining, "endDate": null, "includeNonWorkingDays": false,
    });
    let site = Site::jira(payload)?;
    let said = format!("{} on {}", duration(spent), text(screen, "key"));
    let Some(log) = screen["log"].as_str() else {
        body["worker"] = issue["me"].clone();
        site.change(Method::POST, WORKLOGS, Some(body), false).await.map_err(tempo)?;
        return Ok(After::Done("Worklog Created".into(), said));
    };
    body["originId"] = log.parse::<u64>().map_or_else(|_| json!(log), |n| json!(n));
    site.change(Method::PUT, &format!("{WORKLOGS}/{}/", encode_component(log)), Some(body), false).await.map_err(tempo)?;
    Ok(After::Done("Worklog Saved".into(), said))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_read_like_people_write_them() {
        for (input, expected) in [("1", 3600), ("1.5", 5400), ("30m", 1800), ("1h", 3600), (" 1H 30M ", 5400), ("1h30m", 5400), ("1h 30", 5400), ("1.5h", 5400), ("1h 30.5m", 5460), ("30m 1h", 5400), ("0m", 0)] {
            assert_eq!(seconds(input), Some(expected), "{input}");
        }
        for bad in ["", " ", "h", "1 30", "1h 1h", "1.", ".5", "1..5", "-1h", "1d", "час", "1ч", "1h 2m 3", "99999999999h", "\u{1F552}"] {
            assert_eq!(seconds(bad), None, "{bad}");
        }
        assert_eq!([0, 59, 1800, 3600, 5460].map(duration), ["0h", "0h", "30m", "1h", "1h 31m"]);
    }

    #[test]
    fn ranges_end_today() {
        let friday = NaiveDate::from_ymd_opt(2026, 1, 2).unwrap();
        assert_eq!(range("daily", friday), ["2026-01-02", "2026-01-02"]);
        assert_eq!(range("weekly", friday), ["2025-12-28", "2026-01-02"]);
        assert_eq!(range("monthly", friday), ["2026-01-01", "2026-01-02"]);
        assert_eq!(range("weekly", NaiveDate::from_ymd_opt(2025, 12, 28).unwrap())[0], "2025-12-28");
    }

    #[test]
    fn days_of_odd_dates_are_unknown() {
        assert_eq!(day("2025-11-10 00:00:00.000"), NaiveDate::from_ymd_opt(2025, 11, 10));
        for bad in ["", "2025-11", "десятое ноября", "2025-13-40 00:00"] {
            assert_eq!(day(bad), None, "{bad}");
        }
    }

    #[test]
    fn working_hours_have_one_decimal() {
        let hours = |raw: &str| hours(&json!({"preferences": {"jiraWorkingHoursPerDay": raw}}));
        assert_eq!(["7.5", "6", "7.55", "", "x", ".5", "-1"].map(hours), ["7.5", "6", "8", "8", "8", "8", "8"]);
    }
}
