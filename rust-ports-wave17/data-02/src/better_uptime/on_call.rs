//! Who is on call now, and who follows in the next two weeks.
use super::api::{self, Api};
use crate::kit::{self, array, text, Fault, Page, Row, View};
use chrono::{DateTime, Local, SecondsFormat, TimeDelta, Utc};
use serde_json::{json, Value};

const DAYS: i64 = 14;

fn name(schedule: &Value) -> &str {
    match (text(schedule, "name"), schedule["default_schedule"] == true) {
        ("", true) => "Primary Schedule",
        ("", false) => "On-Call Schedule",
        (name, _) => name,
    }
}

pub async fn load(api: &Api, team: &str, screen: &mut Value) -> Result<(), Fault> {
    let now = Utc::now();
    let from = now.to_rfc3339_opts(SecondsFormat::Millis, true);
    let to = (now + TimeDelta::days(DAYS)).to_rfc3339_opts(SecondsFormat::Millis, true);
    let found = api.all(api::SCHEDULES, team, &[("from", &from), ("to", &to)], "250").await?;
    let mut rows: Vec<Value> = found.iter().map(|one| api::slim(one, &["name", "default_schedule", "shifts", "team_id", "team_name"])).collect();
    rows.sort_by_key(|one| (one["default_schedule"] != true, name(one).to_lowercase()));
    screen["rows"] = json!(rows);
    Ok(())
}

fn time(shift: &Value, field: &str) -> Option<DateTime<Local>> {
    DateTime::parse_from_rfc3339(text(shift, field)).ok().map(|time| time.with_timezone(&Local))
}

/// "17:00" today, "Fri 09:00" within a week, "Dec 24, 09:00" after that.
fn clock(at: Option<DateTime<Local>>, now: DateTime<Local>) -> String {
    let Some(at) = at else { return String::new() };
    let ahead = at.signed_duration_since(now);
    let format = if at.date_naive() == now.date_naive() {
        "%H:%M"
    } else if ahead > TimeDelta::zero() && ahead < TimeDelta::days(7) {
        "%a %H:%M"
    } else {
        "%b %-d, %H:%M"
    };
    at.format(format).to_string()
}

struct Shift<'a> {
    schedule: &'a Value,
    shift: &'a Value,
    now: bool,
}

/// The shift of every schedule that runs now, then the later ones, the next first.
fn shifts<'a>(schedules: &[&'a Value], now: DateTime<Local>) -> Vec<Shift<'a>> {
    let mut rows = vec![];
    let mut later = vec![];
    for &schedule in schedules {
        let all = array(&schedule["shifts"]);
        let running = all.iter().find(|shift| time(shift, "starts_at").is_some_and(|start| start <= now) && time(shift, "ends_at").is_some_and(|end| end > now));
        rows.push(Shift { schedule, shift: running.unwrap_or(&Value::Null), now: true });
        later.extend(all.iter().filter_map(|shift| time(shift, "starts_at").filter(|start| *start > now).map(|start| (start, Shift { schedule, shift, now: false }))));
    }
    later.sort_by_key(|(start, _)| *start);
    rows.extend(later.into_iter().map(|(_, shift)| shift));
    rows
}

fn person(user: &Value) -> String {
    let full = format!("{} {}", text(user, "first_name"), text(user, "last_name"));
    if full.trim().is_empty() { text(user, "email").to_owned() } else { full.trim().to_owned() }
}

fn people(shift: &Value) -> String {
    let names: Vec<String> = array(&shift["users"]).iter().map(|user| format!("{}{}", person(user), if user["on_holiday"] == true { " (on holiday)" } else { "" })).collect();
    if names.is_empty() { "No One on Call".into() } else { names.join(", ") }
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    let (all, filter, now) = (array(&screen["rows"]), text(screen, "filter"), Local::now());
    let teams = api::several_teams(&screen["rows"]);
    let title = |schedule: &Value| match text(schedule, "team_name") {
        team if teams && !team.is_empty() => format!("{} · {team}", name(schedule)),
        _ => name(schedule).to_owned(),
    };
    let chosen: Vec<&Value> = all.iter().filter(|one| filter == "all" || text(one, "id") == filter).collect();
    let (found, hidden) = kit::window(screen, shifts(&chosen, now).into_iter(), |row| {
        let mails: Vec<&str> = array(&row.shift["users"]).iter().map(|user| text(user, "email")).collect();
        format!("{} {} {}", people(row.shift), title(row.schedule), mails.join(" "))
    });
    let mut rows = vec![];
    for (index, row) in found.iter().enumerate() {
        let users = array(&row.shift["users"]);
        let color = match (row.now, users.is_empty()) {
            (false, _) => "secondary-text",
            (true, true) => "red",
            (true, false) => "green",
        };
        let until = clock(time(row.shift, "ends_at"), now);
        let when = match (row.now, until.is_empty()) {
            (_, true) => until,
            (true, _) => format!("until {until}"),
            (false, _) => format!("{} – {until}", clock(time(row.shift, "starts_at"), now)),
        };
        let item = Row {
            id: &format!("shift-{index}"),
            title: &people(row.shift),
            subtitle: &if chosen.len() > 1 { title(row.schedule) } else { String::new() },
            icon: kit::icon(if users.len() > 1 { "people" } else { "person" }, color),
            accessories: vec![kit::tag(if row.shift["override"] == true { "Override" } else { "" }, "orange"), kit::note(when)],
            actions: actions(row, view),
        };
        rows.push((if row.now { "On Call Now".to_owned() } else { format!("Upcoming, Next {DAYS} Days") }, item.build()));
    }
    let empty = rows.is_empty();
    let mut children = kit::sections(rows);
    if empty {
        let mut ids = vec![kit::refresh(view)];
        kit::link(view, &mut ids, "Open in Better Stack", &api::dashboard("oncalls", &Value::Null));
        children.push(kit::nothing(screen, "No On-Call Schedules", "Set up an on-call schedule in Better Stack to see who is on call.", &ids));
    }
    if all.len() > 1 {
        let titles: Vec<(&str, String)> = all.iter().map(|one| (text(one, "id"), title(one))).collect();
        let options = [("all", "All Schedules")].into_iter().chain(titles.iter().map(|(id, title)| (*id, title.as_str())));
        children.push(view.dropdown("Filter by Schedule", filter, "filter", options));
    }
    Page::new("On-Call Schedule", kit::searchable(screen, "Search by person or schedule", hidden, children))
}

fn actions(row: &Shift, view: &mut View) -> Vec<String> {
    let users = array(&row.shift["users"]);
    let mut ids = vec![];
    for user in users.iter().filter(|user| !text(user, "email").is_empty()) {
        let title = if users.len() > 1 { format!("Copy E-Mail of {}", person(user)) } else { "Copy E-Mail".into() };
        ids.push(kit::copy(view, &title, text(user, "email"), "Copied E-Mail"));
    }
    if let Some(number) = users.iter().flat_map(|user| kit::strings(&user["phone_numbers"])).next() {
        ids.push(kit::copy(view, "Copy Phone Number", &number, "Copied Phone Number"));
    }
    kit::link(view, &mut ids, "Open in Better Stack", &api::dashboard("oncalls", row.schedule));
    ids.push(kit::refresh(view));
    ids
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shifts_are_sorted_and_named() {
        let now = Local::now();
        let shift = |from: i64, to: i64, name: &str| json!({"starts_at": (now + TimeDelta::hours(from)).to_rfc3339(), "ends_at": (now + TimeDelta::hours(to)).to_rfc3339(), "users": [{"first_name": name, "email": "a@example.com"}]});
        let (a, b) = (json!({"shifts": [shift(50, 60, "Поздно"), shift(-1, 1, "Ana")]}), json!({"shifts": [shift(2, 3, "Bo"), {"starts_at": "?"}]}));
        let rows = shifts(&[&a, &b], now);
        let shown: Vec<_> = rows.iter().map(|row| (row.now, people(row.shift))).collect();
        assert_eq!(shown, [(true, "Ana".into()), (true, "No One on Call".into()), (false, "Bo".into()), (false, "Поздно".into())]);
        assert_eq!(people(&json!({"users": [{"email": "x@example.com", "on_holiday": true}]})), "x@example.com (on holiday)");
        assert_eq!((name(&json!({"default_schedule": true})), name(&json!({})), name(&json!({"name": "Ночь"}))), ("Primary Schedule", "On-Call Schedule", "Ночь"));
    }

    #[test]
    fn times_get_shorter_when_near() {
        let now = DateTime::parse_from_rfc3339("2026-06-10T12:00:00Z").unwrap().with_timezone(&Local);
        assert_eq!((clock(Some(now), now), clock(None, now)), (now.format("%H:%M").to_string(), String::new()));
        let in_days = |days| clock(Some(now + TimeDelta::days(days)), now);
        assert!(in_days(2).starts_with("Fri ") && in_days(20).starts_with("Jun 30, "));
    }
}
