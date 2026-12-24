//! Remember the Date: saved dates, one-time or repeating, with countdowns.
use crate::{
    clock::{self, Now},
    kit,
    tray::{Menu, MAX_ROWS},
};
use chrono::{DateTime, Datelike, Days, NaiveDate};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const STORE: &str = "dates";
const KEY: &str = "items";
const MAX_ITEMS: usize = 1000;
const REPEATS: [(&str, &str); 4] =
    [("none", "One-time"), ("weekly", "Weekly"), ("monthly", "Monthly"), ("yearly", "Yearly")];
const ICONS: [(&str, &str); 17] = [
    ("Calendar", "Calendar"),
    ("Star", "Star"),
    ("Heart", "Heart"),
    ("Clock", "Clock"),
    ("Person", "Person"),
    ("Globe", "Globe"),
    ("Circle", "Circle"),
    ("🎂", "🎂 Birthday"),
    ("🎁", "🎁 Gift"),
    ("🎉", "🎉 Party"),
    ("💍", "💍 Wedding"),
    ("✈️", "✈️ Travel"),
    ("🎓", "🎓 Study"),
    ("💼", "💼 Work"),
    ("🏠", "🏠 Home"),
    ("🩺", "🩺 Health"),
    ("📌", "📌 Pin"),
];
/// Saved name, title and the colour drawn.
const COLORS: [(&str, &str, &str); 8] = [
    ("", "No Color", ""),
    ("blue", "Blue", "#3B82F6"),
    ("green", "Green", "#22C55E"),
    ("yellow", "Yellow", "#EAB308"),
    ("orange", "Orange", "#F97316"),
    ("red", "Red", "#EF4444"),
    ("magenta", "Magenta", "#D946EF"),
    ("purple", "Purple", "#8B5CF6"),
];

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
struct Item {
    id: String,
    name: String,
    #[serde(default)]
    subtitle: String,
    date: String,
    #[serde(default)]
    icon: String,
    #[serde(default)]
    color: String,
    #[serde(default)]
    repeat: String,
    /// Fields this version does not know are kept.
    #[serde(flatten)]
    rest: Map<String, Value>,
}

impl Item {
    /// The day that counts today: the date itself, or the next time it repeats.
    fn due(&self, now: Now) -> Option<NaiveDate> {
        Some(next_occurrence(parse_date(&self.date, now.zone)?, &self.repeat, now.today()))
    }

    fn icon(&self) -> Value {
        let source = if self.icon.is_empty() { "Calendar" } else { &self.icon };
        match COLORS.iter().find(|(name, ..)| *name == self.color) {
            Some((.., tint)) if !tint.is_empty() => json!({"source": source, "tintColor": tint}),
            _ => json!(source),
        }
    }
}

/// "2026-02-28", or an instant such as a date picker sends, taken as a day in `zone`.
fn parse_date(text: &str, zone: Tz) -> Option<NaiveDate> {
    let text = text.trim();
    NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .ok()
        .or_else(|| Some(DateTime::parse_from_rfc3339(text).ok()?.with_timezone(&zone).date_naive()))
        .filter(|date| (1..=9000).contains(&date.year()))
}

/// The day in that month, or the month's last day if it is shorter.
fn clamped(year: i32, month: u32, day: u32) -> Option<NaiveDate> {
    (28..=day.max(28)).rev().find_map(|last| NaiveDate::from_ymd_opt(year, month, last.min(day)))
}

/// The first repetition that is not over. A date still to come is its own first one.
fn next_occurrence(base: NaiveDate, repeat: &str, today: NaiveDate) -> NaiveDate {
    if base >= today {
        return base;
    }
    let (year, month) = (today.year(), today.month());
    let next = match repeat {
        "weekly" => {
            let wait = 7 + base.weekday().num_days_from_monday() - today.weekday().num_days_from_monday();
            today.checked_add_days(Days::new(u64::from(wait % 7)))
        }
        "monthly" => {
            let following = if month == 12 { (year + 1, 1) } else { (year, month + 1) };
            clamped(year, month, base.day())
                .filter(|date| *date >= today)
                .or_else(|| clamped(following.0, following.1, base.day()))
        }
        "yearly" => clamped(year, base.month(), base.day())
            .filter(|date| *date >= today)
            .or_else(|| clamped(year + 1, base.month(), base.day())),
        _ => None,
    };
    next.unwrap_or(base)
}

fn countdown(due: NaiveDate, today: NaiveDate, by_day: bool) -> String {
    let days = due.signed_duration_since(today).num_days();
    if by_day {
        clock::days_away(days)
    } else {
        clock::roughly_away(days)
    }
}

struct Sorted {
    upcoming: Vec<(NaiveDate, Item)>,
    /// Latest first.
    past: Vec<(NaiveDate, Item)>,
    unreadable: Vec<Item>,
}

fn sort(items: Vec<Item>, now: Now) -> Sorted {
    let mut sorted = Sorted { upcoming: vec![], past: vec![], unreadable: vec![] };
    for item in items {
        match item.due(now) {
            Some(due) if due >= now.today() => sorted.upcoming.push((due, item)),
            Some(due) => sorted.past.push((due, item)),
            None => sorted.unreadable.push(item),
        }
    }
    sorted.upcoming.sort_by_key(|(due, _)| *due);
    sorted.past.sort_by_key(|(due, _)| std::cmp::Reverse(*due));
    sorted
}

/// "Mum's birthday in 5 days", with a long name cut to 15 characters.
fn headline(due: NaiveDate, item: &Item, today: NaiveDate, by_day: bool) -> String {
    let name = ui::clean_line(&item.name, 400);
    let mut short: String = name.chars().take(15).collect();
    if short.len() < name.len() {
        short.push('…');
    }
    format!("{short} {}", countdown(due, today, by_day))
}

fn row(view: &mut View, due: Option<NaiveDate>, item: &Item, today: NaiveDate, preferences: &Value) -> Value {
    let id = item.id.as_str();
    let actions = vec![view.action("Edit Item", "edit", id), view.action("Remove Item", "remove", id)];
    let mut row = ui::list_item(id, &item.name, &item.subtitle, None, actions);
    let mut accessories = vec![];
    let repeat = REPEATS.iter().skip(1).find(|(value, _)| *value == item.repeat);
    if let Some((_, title)) = repeat {
        accessories.push(json!({"tag": {"value": title, "color": "blue"}}));
    }
    match due {
        Some(due) => {
            if preferences["showDate"] == true {
                accessories.push(json!({"text": due.to_string(), "icon": "Calendar"}));
            }
            let text = countdown(due, today, preferences["showCountdownByDay"] == true);
            accessories.push(json!({"text": text, "icon": "Clock"}));
        }
        None => accessories.push(json!({"text": ui::clean_line(&item.date, 80)})),
    }
    row["props"]["accessories"] = json!(accessories);
    row["props"]["icon"] = item.icon();
    row
}

fn list(items: Vec<Item>, preferences: &Value, state: &mut Value) -> Value {
    let now = Now::read();
    let (today, sorted) = (now.today(), sort(items, now));
    let mut view = View::default();
    let create = view.action("Create Date", "create", Value::Null);
    let groups = [
        ("Upcoming Dates", sorted.upcoming.into_iter().map(|(due, item)| (Some(due), item)).collect::<Vec<_>>()),
        ("Past Dates", sorted.past.into_iter().map(|(due, item)| (Some(due), item)).collect()),
        ("Date Not Readable, Edit to Correct", sorted.unreadable.into_iter().map(|item| (None, item)).collect()),
    ];
    let mut children = vec![];
    for (title, items) in groups {
        let rows: Vec<Value> = items.iter().map(|(due, item)| row(&mut view, *due, item, today, preferences)).collect();
        if !rows.is_empty() {
            children.push(ui::section(title, rows));
        }
    }
    if children.is_empty() {
        let text = "Press Enter to add one.";
        children.push(ui::empty("List.EmptyView", "No dates yet", text, std::slice::from_ref(&create)));
    }
    let root = json!({"searchBarPlaceholder": "Search your dates", "actionIds": [create]});
    view.finish(state, "Days List", ui::node("List", root, children))
}

type Errors = HashMap<&'static str, String>;

fn form(item: Option<&Item>, back: bool, errors: &Errors, state: &mut Value) -> Value {
    let mut view = View::default();
    let (title, submit) = match item {
        Some(item) => ("Edit Date", view.submit("Save Changes", "save", item.id.as_str())),
        None => ("Create Date", view.submit("Create Date", "save", Value::Null)),
    };
    let new = Item { repeat: "none".into(), icon: "Calendar".into(), ..Item::default() };
    let item = item.unwrap_or(&new);
    let known = |options: &[(&str, &str)], value: &str| options.iter().any(|(option, _)| *option == value);
    let repeat = if known(&REPEATS, &item.repeat) { &item.repeat } else { "none" };
    let icon = if known(&ICONS, &item.icon) { &item.icon } else { "Calendar" };
    let colors = COLORS.map(|(name, title, _)| (name, title));
    let color = if known(&colors, &item.color) { &item.color } else { "" };
    let fields = vec![
        kit::with_error(kit::field("Form.TextField", "name", "Name", &item.name, "Name"), errors.get("name")),
        kit::field("Form.TextField", "subtitle", "Subtitle", &item.subtitle, "Optional"),
        kit::with_error(
            kit::field("Form.DatePicker", "date", "Date", &item.date, "Year-month-day, for example 2027-03-31"),
            errors.get("date"),
        ),
        kit::choice("repeat", "Repeat", repeat, &REPEATS),
        kit::choice("icon", "Icon", icon, &ICONS),
        kit::choice("color", "Color", color, &colors),
    ];
    let mut root = json!({"actionIds": [submit]});
    if back {
        root["backActionId"] = json!(view.callback("list", Value::Null));
    }
    view.finish(state, title, ui::node("Form", root, fields))
}

/// `screen` is null for the list, "new" for an empty form, or the id of the item to edit.
async fn show(ctx: &ExtensionContext, command: &str, preferences: &Value, state: &mut Value, errors: Errors) -> Value {
    let items = match kit::load::<Item>(ctx, STORE, KEY).await {
        Ok(items) => items,
        Err(error) => return kit::problem(View::default(), state, "Your dates could not be loaded", &error, false),
    };
    let screen = state["screen"].as_str().map(str::to_owned);
    let edited = items.iter().find(|item| Some(&item.id) == screen.as_ref());
    match screen.as_deref() {
        Some("new") => form(None, command == "list", &errors, state),
        Some(_) if edited.is_some() => form(edited, true, &errors, state),
        _ => list(items, preferences, state),
    }
}

async fn save(
    ctx: &ExtensionContext,
    command: &str,
    payload: &Value,
    state: &mut Value,
    id: Option<String>,
) -> CoreResult {
    let typed = |key: &str| kit::typed(payload, key);
    let date = parse_date(&typed("date"), Now::read().zone);
    let mut errors = Errors::new();
    if typed("name").is_empty() {
        errors.insert("name", "Enter a name".into());
    }
    if date.is_none() {
        let empty = typed("date").is_empty();
        let text = if empty { "Enter a date" } else { "This is not a date. Write it like 2027-03-31." };
        errors.insert("date", text.into());
    }
    let (Some(date), true) = (date, errors.is_empty()) else {
        return Ok(show(ctx, command, &payload["preferences"], state, errors).await);
    };
    let text = if id.is_some() { "Date updated" } else { "Date saved" };
    let fresh = Item {
        id: id.clone().unwrap_or_else(kit::new_id),
        name: typed("name"),
        subtitle: typed("subtitle"),
        date: date.to_string(),
        icon: typed("icon"),
        color: typed("color"),
        repeat: typed("repeat"),
        rest: Map::new(),
    };
    kit::edit(ctx, STORE, KEY, move |items: &mut Vec<Item>| {
        if id.is_some() {
            let old = items.iter_mut().find(|item| item.id == fresh.id).ok_or("That date was already removed")?;
            *old = Item { rest: std::mem::take(&mut old.rest), ..fresh };
        } else if items.len() >= MAX_ITEMS {
            return Err(format!("The list can hold {MAX_ITEMS} dates"));
        } else {
            items.push(fresh);
        }
        Ok(())
    })
    .await?;
    state["screen"] = Value::Null;
    Ok(kit::notice(show(ctx, command, &payload["preferences"], state, Errors::new()).await, text, true))
}

async fn act(ctx: &ExtensionContext, command: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    let mut text = "";
    match verb.as_str() {
        "create" => state["screen"] = json!("new"),
        "edit" => state["screen"] = data,
        "list" => state["screen"] = Value::Null,
        "save" => return save(ctx, command, payload, state, data.as_str().map(str::to_owned)).await,
        "remove" => {
            let items = kit::load::<Item>(ctx, STORE, KEY).await?;
            if let Some(item) = items.into_iter().find(|item| data == item.id.as_str()) {
                let question = format!("Remove {}?", ui::clean_line(&item.name, 100));
                if !kit::confirm(ctx, &question, "This cannot be undone.", "Remove").await? {
                    return Ok(sdk::unchanged());
                }
                kit::edit(ctx, STORE, KEY, move |items: &mut Vec<Item>| {
                    items.retain(|other| other.id != item.id);
                    Ok(())
                })
                .await?;
                text = "Date removed";
            }
        }
        _ => {}
    }
    Ok(kit::notice(show(ctx, command, &payload["preferences"], state, Errors::new()).await, text, true))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let preferences = &payload["preferences"];
    match (command, op) {
        ("up-next", "extension:run-command") => {
            let now = Now::read();
            let sorted = sort(kit::load(ctx, STORE, KEY).await?, now);
            let by_day = preferences["showCountdownByDay"] == true;
            Ok(sdk::no_view(&match sorted.upcoming.first() {
                Some((due, item)) => headline(*due, item, now.today(), by_day),
                None => "No upcoming dates".into(),
            }))
        }
        (_, "extension:run-command") => {
            state["screen"] = if command == "index" { json!("new") } else { Value::Null };
            Ok(show(ctx, command, preferences, state, Errors::new()).await)
        }
        (_, "extension:invoke-action") => act(ctx, command, payload, state).await,
        _ => Ok(sdk::unchanged()),
    }
}

pub async fn menu(ctx: &ExtensionContext, preferences: &Value) -> Menu {
    let mut menu = Menu::new("Remember the Date");
    let by_day = preferences["showCountdownByDay"] == true;
    let now = Now::read();
    match kit::load::<Item>(ctx, STORE, KEY).await {
        Err(_) => menu.label("Your dates could not be loaded"),
        Ok(items) => {
            let upcoming = sort(items, now).upcoming;
            match upcoming.first() {
                Some((due, item)) => {
                    menu.title = headline(*due, item, now.today(), by_day);
                    menu.tooltip = menu.title.clone();
                }
                None => menu.label("No upcoming dates"),
            }
            for (due, item) in upcoming.iter().take(MAX_ROWS) {
                let icon = if item.icon.is_ascii() { String::new() } else { format!("{} ", item.icon) };
                let text = countdown(*due, now.today(), by_day);
                menu.command(&format!("{icon}{}   {text}", ui::clean_line(&item.name, 120)), "list");
            }
        }
    }
    menu.separator();
    menu.command("Create Date", "index");
    menu.command("Days List", "list");
    menu.settings();
    menu
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::tests::now;

    fn day(text: &str) -> NaiveDate {
        text.parse().unwrap()
    }

    fn check(repeat: &str, cases: &[(&str, &str, &str)]) {
        for (base, today, next) in cases {
            assert_eq!(next_occurrence(day(base), repeat, day(today)), day(next), "{repeat} {base} on {today}");
        }
    }

    #[test]
    fn one_time_dates_stay() {
        check("none", &[("2025-01-10", "2026-06-15", "2025-01-10"), ("2027-01-10", "2026-06-15", "2027-01-10")]);
        check("", &[("2025-01-10", "2026-06-15", "2025-01-10")]);
    }

    #[test]
    fn yearly_dates_handle_29_february_and_the_year_end() {
        check("yearly", &[
            ("2024-02-29", "2026-01-01", "2026-02-28"),
            ("2024-02-29", "2026-02-28", "2026-02-28"),
            ("2024-02-29", "2026-03-01", "2027-02-28"),
            ("2024-02-29", "2027-03-01", "2028-02-29"),
            ("2024-02-29", "2028-02-29", "2028-02-29"),
            // 2100 is not a leap year.
            ("2024-02-29", "2099-12-31", "2100-02-28"),
            ("2020-12-31", "2026-12-31", "2026-12-31"),
            ("2020-12-31", "2027-01-01", "2027-12-31"),
            ("2020-01-01", "2026-12-31", "2027-01-01"),
            ("2020-06-15", "2026-06-16", "2027-06-15"),
        ]);
    }

    #[test]
    fn monthly_dates_use_the_last_day_of_short_months() {
        check("monthly", &[
            ("2025-01-31", "2026-02-01", "2026-02-28"),
            ("2025-01-31", "2028-02-01", "2028-02-29"),
            ("2025-01-31", "2026-02-28", "2026-02-28"),
            ("2025-01-31", "2026-03-01", "2026-03-31"),
            ("2025-01-31", "2026-04-30", "2026-04-30"),
            ("2025-01-15", "2026-12-20", "2027-01-15"),
            ("2025-01-01", "2026-03-02", "2026-04-01"),
        ]);
    }

    #[test]
    fn weekly_dates_cross_the_year_end() {
        check("weekly", &[
            ("2026-01-06", "2026-12-31", "2027-01-05"),
            ("2026-01-07", "2026-02-18", "2026-02-18"),
            ("2026-01-07", "2026-02-19", "2026-02-25"),
            ("2026-01-04", "2026-02-22", "2026-02-22"),
        ]);
    }

    #[test]
    fn a_repeating_date_does_not_happen_before_it_starts() {
        check("yearly", &[("2027-06-15", "2026-01-01", "2027-06-15")]);
        check("monthly", &[("2026-09-10", "2026-06-01", "2026-09-10")]);
        check("weekly", &[("2026-09-10", "2026-06-01", "2026-09-10")]);
    }

    #[test]
    fn typed_dates_are_checked() {
        let zone: Tz = "Asia/Almaty".parse().unwrap();
        assert_eq!(parse_date(" 2024-02-29 ", zone), Some(day("2024-02-29")));
        // Midnight in Almaty is still the day before in UTC.
        assert_eq!(parse_date("2026-12-31T19:00:00.000Z", zone), Some(day("2027-01-01")));
        for bad in ["", "2026-02-29", "31.12.2026", "tomorrow", "2026-13-01", "0000-01-01", "+99999-01-01", "２０２６"] {
            assert_eq!(parse_date(bad, zone), None, "{bad}");
        }
    }

    #[test]
    fn dates_are_sorted_around_today() {
        let item = |name: &str, date: &str, repeat: &str| Item {
            name: name.into(),
            date: date.into(),
            repeat: repeat.into(),
            ..Item::default()
        };
        let items = vec![
            item("old", "2020-01-01", ""),
            item("trip", "2027-01-05", "none"),
            item("today", "2027-01-01", ""),
            item("recent", "2026-12-31", ""),
            item("yearly", "1990-01-03", "yearly"),
            item("bad", "soon", ""),
        ];
        // In UTC it is still 31 December, in Almaty already the new year.
        let sorted = sort(items, now("2026-12-31T20:00:00Z", "Asia/Almaty"));
        let names = |list: &[(NaiveDate, Item)]| list.iter().map(|(_, i)| i.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&sorted.upcoming), ["today", "yearly", "trip"]);
        assert_eq!(names(&sorted.past), ["recent", "old"]);
        assert_eq!(sorted.unreadable.len(), 1);
    }

    #[test]
    fn headlines_cut_names_between_characters() {
        let item = Item { name: "День рождения бабушки 🎂".into(), ..Item::default() };
        assert_eq!(headline(day("2027-01-05"), &item, day("2026-12-31"), true), "День рождения б… in 5 days");
        let short = Item { name: "Trip".into(), ..Item::default() };
        assert_eq!(headline(day("2027-12-31"), &short, day("2026-12-31"), false), "Trip in 1 year");
        assert_eq!(headline(day("2027-12-31"), &short, day("2026-12-31"), true), "Trip in 365 days");
    }
}
