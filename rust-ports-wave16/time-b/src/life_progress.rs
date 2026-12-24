//! Life Progress: how much of the day, the year and a life of 80 years has passed, and
//! countdowns to saved dates.
use crate::{clock::Now, kit, tray::Menu};
use chrono::{Datelike, Months, NaiveDate, Timelike, Weekday};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const STORE: &str = "life-progress";
const KEY: &str = "countdownDates";
const MAX_DATES: usize = 500;
const LIFE_YEARS: i32 = 80;
const OLDEST: i32 = 110;
const BAR: i64 = 20;
/// Filled and empty signs of the bar.
const SYMBOLS: [(&str, &str); 6] = [("■", "□"), ("●", "○"), ("♥︎", "♡"), ("✿", "❀"), ("★", "☆"), ("✪", "✩")];
const SECTIONS: [&str; 3] = ["Countdown Date", "You have", "You may be able to"];
const ICONS: [(&str, &str); 14] = [
    ("", "⏳ Hourglass"),
    ("🎂", "🎂 Birthday"),
    ("🎉", "🎉 Party"),
    ("🎁", "🎁 Gift"),
    ("💍", "💍 Wedding"),
    ("❤️", "❤️ Love"),
    ("✈️", "✈️ Travel"),
    ("🏖️", "🏖️ Holiday"),
    ("🎓", "🎓 Study"),
    ("💼", "💼 Work"),
    ("🏠", "🏠 Home"),
    ("👶", "👶 Baby"),
    ("🏁", "🏁 Goal"),
    ("📌", "📌 Pin"),
];

#[derive(Clone, Deserialize, Serialize)]
struct Countdown {
    id: String,
    title: String,
    #[serde(default)]
    description: String,
    /// "2027-06-12"
    date: String,
    #[serde(default)]
    icon: String,
    /// Fields this version does not know are kept.
    #[serde(flatten)]
    rest: Map<String, Value>,
}

fn parse_date(text: &str) -> Option<NaiveDate> {
    let date = NaiveDate::parse_from_str(text.trim(), "%Y-%m-%d").ok()?;
    (1..=9999).contains(&date.year()).then_some(date)
}

/// The birthday from the settings, or `None` when it cannot be one.
fn birthday(preferences: &Value, today: NaiveDate) -> Option<NaiveDate> {
    parse_date(ui::text(preferences, "birthday")).filter(|day| *day <= today && today.year() - day.year() <= OLDEST)
}

fn days(from: NaiveDate, to: NaiveDate) -> i64 {
    to.signed_duration_since(from).num_days()
}

/// Whole months from one day to a later one.
fn months(from: NaiveDate, to: NaiveDate) -> i64 {
    let months = i64::from(to.year() - from.year()) * 12 + i64::from(to.month()) - i64::from(from.month());
    (months - i64::from(to.day() < from.day())).max(0)
}

/// One measured period: how much of it is over, and its length.
struct Progress {
    name: &'static str,
    unit: &'static str,
    done: i64,
    total: i64,
}

/// Day, week, month and year. The present hour or day counts as over.
fn periods(now: Now, preferences: &Value) -> [Progress; 4] {
    let today = now.today();
    let first: Weekday = ui::text(preferences, "weekStart").parse().unwrap_or(Weekday::Sun);
    let into_week = (7 + today.weekday().num_days_from_monday() - first.num_days_from_monday()) % 7;
    let month = today.with_day(1).and_then(|first| Some(days(first, first.checked_add_months(Months::new(1))?)));
    let year = if today.leap_year() { 366 } else { 365 };
    [
        Progress { name: "Day", unit: "Hour", done: i64::from(now.local().hour()) + 1, total: 24 },
        Progress { name: "Week", unit: "Day", done: i64::from(into_week) + 1, total: 7 },
        Progress { name: "Month", unit: "Day", done: today.day().into(), total: month.unwrap_or(30) },
        Progress { name: "Year", unit: "Day", done: today.ordinal().into(), total: year },
    ]
}

/// "■■■■□□ 66%"
fn bar(done: i64, total: i64, preferences: &Value) -> String {
    let symbol = ui::text(preferences, "progressSymbol");
    let (full, blank) = SYMBOLS.iter().find(|(full, _)| *full == symbol).unwrap_or(&SYMBOLS[0]);
    let (done, total) = (done.clamp(0, total.max(1)), total.max(1));
    let filled = (done * BAR / total) as usize;
    format!("{}{} {}%", full.repeat(filled), blank.repeat(BAR as usize - filled), done * 100 / total)
}

struct Row {
    section: &'static str,
    icon: &'static str,
    title: String,
    done: i64,
    total: i64,
}

fn plural(count: i64, word: &str) -> String {
    format!("{count} {word}{}", if count == 1 { "" } else { "s" })
}

fn rows(now: Now, born: NaiveDate, preferences: &Value) -> Vec<Row> {
    let today = now.today();
    let end = born.checked_add_months(Months::new(LIFE_YEARS as u32 * 12)).unwrap_or(today);
    let (life, spent) = (days(born, end), days(born, today));
    let left = days(today, end).max(0);
    let mut rows = vec![];
    for (period, icon) in periods(now, preferences).into_iter().zip(["🕐", "💼", "🌙", "🎄"]) {
        let rest = plural(period.total - period.done, &period.unit.to_lowercase());
        let title = format!("{rest} left in the {}", period.name.to_lowercase());
        rows.push(Row { section: SECTIONS[0], icon, title, done: period.done, total: period.total });
    }
    let years = i64::from(today.year() - born.year());
    let centuries = i64::from(today.year() / 100 - born.year() / 100) + 1;
    let mut add = |section, icon, title, done, total| rows.push(Row { section, icon, title, done, total });
    add(SECTIONS[1], "☀️", format!("Lived {}", plural(spent, "day")), spent, life);
    add(SECTIONS[1], "🎊", format!("Seen {}", plural(years, "New Year's Day")), years, LIFE_YEARS.into());
    let title = if centuries == 1 { "Lived in 1 century".into() } else { format!("Lived in {centuries} centuries") };
    add(SECTIONS[1], "🚀", title, spent, life);
    if left == 0 {
        add(SECTIONS[2], "🌟", format!("Enjoy every day beyond {LIFE_YEARS} years"), life, life);
        return rows;
    }
    let pay = months(today, end);
    add(SECTIONS[2], "💰", format!("Receive {}", plural(pay, "more paycheck")), LIFE_YEARS as i64 * 12 - pay, LIFE_YEARS as i64 * 12);
    add(SECTIONS[2], "🎡", format!("Spend {}", plural(left / 7, "more weekend")), spent, life);
    add(SECTIONS[2], "🌙", format!("Enjoy {}", plural(left, "more night")), spent, life);
    rows
}

/// "12 days until Trip", "3 days since Trip", "Trip is today".
fn countdown(item: &Countdown, today: NaiveDate) -> String {
    let title = ui::clean_line(&item.title, 200);
    match parse_date(&item.date).map(|date| days(today, date)) {
        None => format!("{title} has an unreadable date"),
        Some(0) => format!("{title} is today"),
        Some(left) if left > 0 => format!("{} until {title}", plural(left, "day")),
        Some(left) => format!("{} since {title}", plural(-left, "day")),
    }
}

/// Coming dates first, the nearest at the top, then the past ones.
fn sorted(mut dates: Vec<Countdown>, today: NaiveDate) -> Vec<Countdown> {
    dates.sort_by_key(|item| {
        let left = parse_date(&item.date).map_or(i64::MIN, |date| days(today, date));
        (left < 0, left.saturating_abs())
    });
    dates
}

pub async fn menu(ctx: &ExtensionContext, preferences: &Value, now: Now) -> Menu {
    let wanted = ui::text(preferences, "commandMetadata");
    let periods = periods(now, preferences);
    let shown = periods.iter().find(|period| period.name == wanted).unwrap_or(&periods[3]);
    let title = format!("{}/{} {} of {}", shown.done, shown.total, shown.unit, shown.name);
    let mut menu = Menu::new(&title);
    if preferences["showTitle"] != false {
        menu.title = title;
    }
    let color = if preferences["colorIcon"] == false { "progress" } else { "color" };
    menu.icon = format!("resources/tray/{color}-{:02}.png", (shown.done * 12 / shown.total.max(1)).clamp(0, 12));
    for period in &periods {
        let unit = if period.unit == "Hour" { "hours" } else { "days" };
        let share = period.done * 100 / period.total.max(1);
        menu.label(&format!("{}: {} of {} {unit} ({share}%)", period.name, period.done, period.total));
    }
    match kit::load::<Countdown>(ctx, STORE, KEY).await {
        Ok(dates) if dates.is_empty() => {}
        Ok(dates) => {
            menu.separator();
            for item in sorted(dates, now.today()).iter().take(5) {
                menu.label(&countdown(item, now.today()));
            }
        }
        Err(_) => menu.label("Your dates could not be loaded"),
    }
    menu.separator();
    let clock = if preferences["hour24"] == false { "%-I:%M %p" } else { "%H:%M" };
    menu.label(&now.local().format(&format!("%A, %-d %B %Y {clock}")).to_string());
    menu.command("Open Life Progress", "life-progress");
    menu.settings();
    menu
}

fn list(dates: Vec<Countdown>, preferences: &Value, state: &mut Value) -> Value {
    let now = Now::read();
    let today = now.today();
    let born = birthday(preferences, today);
    let usual = NaiveDate::from_ymd_opt(1995, 1, 1).unwrap_or_default();
    let mut view = View::default();
    let general = vec![view.action("Add Countdown Date", "add", Value::Null), view.action("Extension Settings", "settings", Value::Null)];
    let filter = SECTIONS.iter().copied().find(|section| *section == ui::text(state, "filter"));
    let mut groups: Vec<(&str, Vec<Value>)> = SECTIONS.map(|section| (section, vec![])).into();
    for (index, row) in rows(now, born.unwrap_or(usual), preferences).into_iter().enumerate() {
        let subtitle = if preferences["showProgressBar"] == false { String::new() } else { bar(row.done, row.total, preferences) };
        let mut item = ui::list_item(&format!("fact-{index}"), &row.title, &subtitle, None, general.clone());
        item["props"]["icon"] = json!(row.icon);
        if let Some((_, items)) = groups.iter_mut().find(|(section, _)| *section == row.section) {
            items.push(item);
        }
    }
    for item in sorted(dates, today).iter().take(100) {
        let mut actions = general.clone();
        actions.insert(1, view.action("Remove Countdown Date", "remove", item.id.as_str()));
        let day = parse_date(&item.date).map(|date| date.format("%-d %b %Y").to_string());
        let mut row = ui::list_item(&item.id, &countdown(item, today), &item.description, day.as_deref(), actions);
        let past = parse_date(&item.date).is_some_and(|date| date < today);
        let icon = if past { "⌛" } else { "⏳" };
        row["props"]["icon"] = json!(if item.icon.is_empty() { icon } else { &item.icon });
        groups[0].1.push(row);
    }
    if preferences["countdownDateFirst"] == false {
        groups.rotate_left(1);
    }
    let mut children = vec![];
    if born.is_none() {
        let open = view.action("Open Settings", "settings", Value::Null);
        let text = "It should look like 1995-01-01, which is used until then";
        children.push(ui::list_item("birthday", "Set your birthday in the settings", text, None, vec![open]));
    } else if born.is_some_and(|born| (born.month(), born.day()) == (today.month(), today.day())) {
        let mut row = ui::list_item("birthday", "Happy birthday!", "", None, general.clone());
        row["props"]["icon"] = json!("🎂");
        children.push(row);
    }
    let shown = groups.into_iter().filter(|(section, _)| filter.is_none_or(|filter| filter == *section));
    children.extend(shown.map(|(section, rows)| ui::section(section, rows)));
    let options = std::iter::once(("All", "All")).chain(SECTIONS.map(|section| (section, section)));
    let dropdown = view.dropdown("Section", filter.unwrap_or("All"), "filter", options);
    let root = json!({"searchBarPlaceholder": "Search progress", "searchBarAccessory": dropdown, "actionIds": general});
    view.finish(state, "Life Progress", ui::node("List", root, children))
}

type Errors = HashMap<&'static str, String>;

fn form(payload: &Value, errors: &Errors, state: &mut Value) -> Value {
    let typed = |id: &str| kit::typed(payload, id);
    let mut view = View::default();
    let submit = view.submit("Add Countdown Date", "save", Value::Null);
    let fields = vec![
        kit::with_error(
            kit::field("Form.DatePicker", "date", "Date", &typed("date"), "Year-month-day, for example 2027-03-31"),
            errors.get("date"),
        ),
        kit::with_error(kit::field("Form.TextField", "title", "Title", &typed("title"), "Summer holiday"), errors.get("title")),
        kit::choice("icon", "Icon", &typed("icon"), &ICONS),
        kit::field("Form.TextField", "description", "Description", &typed("description"), "Optional"),
    ];
    let root = json!({"actionIds": [submit], "backActionId": view.callback("list", Value::Null)});
    view.finish(state, "Add Countdown Date", ui::node("Form", root, fields))
}

async fn show(ctx: &ExtensionContext, preferences: &Value, state: &mut Value) -> Value {
    match kit::load::<Countdown>(ctx, STORE, KEY).await {
        Ok(dates) => list(dates, preferences, state),
        Err(error) => kit::problem(View::default(), state, "Your dates could not be loaded", &error, false),
    }
}

async fn save(ctx: &ExtensionContext, payload: &Value) -> Result<(), Errors> {
    let typed = |id: &str| kit::typed(payload, id);
    let mut errors = Errors::new();
    let date = parse_date(&typed("date"));
    if date.is_none() {
        errors.insert("date", "Enter a date like 2027-03-31".into());
    }
    if typed("title").is_empty() {
        errors.insert("title", "Enter a title".into());
    }
    let (Some(date), true) = (date, errors.is_empty()) else { return Err(errors) };
    let item = Countdown {
        id: kit::new_id(),
        title: typed("title"),
        description: typed("description"),
        date: date.to_string(),
        icon: typed("icon"),
        rest: Map::new(),
    };
    let saved = kit::edit(ctx, STORE, KEY, move |dates: &mut Vec<Countdown>| {
        if dates.len() >= MAX_DATES {
            return Err(format!("The list can hold {MAX_DATES} dates"));
        }
        dates.push(item);
        Ok(())
    });
    saved.await.map_err(|error| Errors::from([("title", error)]))
}

pub async fn handle(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let mut text = "";
    match op {
        "extension:run-command" => {}
        "extension:invoke-action" => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            match verb.as_str() {
                "filter" => state["filter"] = json!(kit::typed(payload, "value")),
                "settings" => return kit::open_settings(ctx).await,
                "add" => return Ok(form(&Value::Null, &Errors::new(), state)),
                "save" => {
                    if let Err(errors) = save(ctx, payload).await {
                        return Ok(form(payload, &errors, state));
                    }
                    text = "Date added";
                }
                "remove" => {
                    let dates = kit::load::<Countdown>(ctx, STORE, KEY).await?;
                    if let Some(item) = dates.into_iter().find(|item| data == item.id.as_str()) {
                        let question = format!("Remove {}?", ui::clean_line(&item.title, 100));
                        if !kit::confirm(ctx, &question, "This cannot be undone.", "Remove").await? {
                            return Ok(sdk::unchanged());
                        }
                        kit::edit(ctx, STORE, KEY, move |dates: &mut Vec<Countdown>| {
                            dates.retain(|other| other.id != item.id);
                            Ok(())
                        })
                        .await?;
                        text = "Date removed";
                    }
                }
                _ => {}
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(kit::notice(show(ctx, preferences, state).await, text, true))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::tests::now;

    fn day(text: &str) -> NaiveDate {
        text.parse().unwrap()
    }

    #[test]
    fn periods_count_the_present_day() {
        // Thursday, 24 December 2026, 15:00.
        let now = now("2026-12-24T10:00:00Z", "Asia/Almaty");
        let shown = |start: &str| periods(now, &json!({"weekStart": start})).map(|period| (period.done, period.total));
        assert_eq!(shown("Sunday"), [(16, 24), (5, 7), (24, 31), (358, 365)]);
        assert_eq!((shown("Monday")[1], shown("Thursday")[1], shown("Friday")[1]), ((4, 7), (1, 7), (7, 7)));
        assert_eq!(shown("nonsense")[1], (5, 7));
    }

    #[test]
    fn a_life_is_measured_to_eighty_years() {
        let now = now("2026-12-24T10:00:00Z", "UTC");
        let titles = |born: &str| -> Vec<String> {
            rows(now, day(born), &Value::Null).into_iter().skip(4).map(|row| row.title).collect()
        };
        assert_eq!(titles("1995-01-01"), [
            "Lived 11680 days",
            "Seen 31 New Year's Days",
            "Lived in 2 centuries",
            "Receive 576 more paychecks",
            "Spend 2505 more weekends",
            "Enjoy 17540 more nights",
        ]);
        assert_eq!(titles("1930-02-28").last().unwrap(), "Enjoy every day beyond 80 years");
        assert_eq!(titles("2026-12-24")[0], "Lived 0 days");
        assert_eq!(titles("2004-02-29").len(), 6);
    }

    #[test]
    fn birthdays_have_to_be_possible() {
        let of = |text: &str| birthday(&json!({"birthday": text}), day("2026-12-24"));
        assert_eq!(of("2004-02-29"), Some(day("2004-02-29")));
        for bad in ["", "2027-01-01", "1900-01-01", "2005-02-29", "01.01.1995", "завтра"] {
            assert_eq!(of(bad), None, "{bad}");
        }
    }

    #[test]
    fn bars_stay_in_bounds() {
        let shown = |done, total, symbol: &str| bar(done, total, &json!({"progressSymbol": symbol}));
        assert_eq!(shown(1, 2, "★"), format!("{}{} 50%", "★".repeat(10), "☆".repeat(10)));
        assert_eq!(shown(5, 0, "?"), format!("{} 100%", "■".repeat(20)));
        assert_eq!(shown(-3, 9, "■"), format!("{} 0%", "□".repeat(20)));
    }

    #[test]
    fn dates_count_down_and_up() {
        let item = |date: &str| Countdown {
            id: date.into(),
            title: "Той".into(),
            description: String::new(),
            date: date.into(),
            icon: String::new(),
            rest: Map::new(),
        };
        let today = day("2026-12-24");
        let shown = |date: &str| countdown(&item(date), today);
        assert_eq!(shown("2026-12-25"), "1 day until Той");
        assert_eq!(shown("2026-12-24"), "Той is today");
        assert_eq!(shown("2026-12-22"), "2 days since Той");
        assert_eq!(shown("x"), "Той has an unreadable date");
        let dates = ["2026-01-01", "x", "2027-05-01", "2026-12-23", "2026-12-30"].map(item).into();
        let order: Vec<String> = sorted(dates, today).into_iter().map(|item| item.id).collect();
        assert_eq!(order, ["2026-12-30", "2027-05-01", "2026-12-23", "2026-01-01", "x"]);
    }
}
