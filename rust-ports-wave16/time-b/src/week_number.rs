//! Week Number: the number of the week in the menu bar, and of the week of any date.
use crate::{clock::Now, kit, tray::Menu};
use chrono::{Datelike, Days, NaiveDate, Weekday};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

/// Weeks from Monday are ISO weeks. Otherwise week 1 starts on the first Sunday or Saturday of
/// a year, and the days before it belong to the last week of the year before.
fn week(date: NaiveDate, preferences: &Value) -> u32 {
    let first = match ui::text(preferences, "weekStart") {
        "Sunday" => Weekday::Sun,
        "Saturday" => Weekday::Sat,
        _ => return date.iso_week().week(),
    };
    let into = (7 + date.weekday().num_days_from_monday() - first.num_days_from_monday()) % 7;
    date.checked_sub_days(Days::new(into.into())).unwrap_or(date).ordinal0() / 7 + 1
}

pub fn menu(preferences: &Value, now: Now) -> Menu {
    let today = now.today();
    let number = week(today, preferences);
    let mut menu = Menu::new(&format!("Week {number}"));
    let shown = if preferences["weekNumberText"] == false { String::new() } else { number.to_string() };
    menu.title = format!("{}{shown}{}", ui::text(preferences, "prefix"), ui::text(preferences, "suffix")).trim().into();
    let icon = match ui::text(preferences, "icon") {
        "number-16" => format!("week-{number:02}"),
        "calendar-16" => "calendar".into(),
        "clock-16" => "clock".into(),
        "app-window-grid-3x3-16" => "square".into(),
        "cd-16" => "circle".into(),
        "progress" => format!("progress-{:02}", (number * 12 / 53).min(12)),
        _ => String::new(),
    };
    if !icon.is_empty() {
        menu.icon = format!("resources/tray/{icon}.png");
    }
    menu.label(&format!("Week {number}"));
    menu.label(&today.format("%A, %-d %B %Y").to_string());
    menu.separator();
    menu.action("Copy Week Number", json!({"copy": number.to_string()}));
    menu.command("Find Week Number", "find-week-number");
    menu.settings();
    menu
}

fn parse(text: &str) -> Option<NaiveDate> {
    let date = NaiveDate::parse_from_str(text.trim(), "%Y-%m-%d").ok()?;
    (1..=9999).contains(&date.year()).then_some(date)
}

/// `force` puts the date into the field, instead of leaving what is typed there.
fn form(state: &mut Value, preferences: &Value, force: bool, wrong: bool) -> Value {
    let text = ui::text(state, "date").to_owned();
    let mut view = View::default();
    let mut actions = vec![view.submit("Show Week Number", "show", Value::Null)];
    let result = match parse(&text) {
        Some(date) => {
            let number = week(date, preferences);
            actions.push(view.action("Copy Week Number", "copy", number.to_string()));
            format!("Week {number} ({})", date.format("%A, %-d %B %Y"))
        }
        None => "Enter a date like 2027-03-31".into(),
    };
    actions.push(view.action("Use Today", "today", Value::Null));
    actions.push(view.action("Extension Settings", "settings", Value::Null));
    let mut date = kit::field("Form.DatePicker", "date", "Date", &text, "Year-month-day, for example 2027-03-31");
    date["props"]["actionId"] = json!(view.callback("change", Value::Null));
    if force {
        date["props"]["value"] = json!(text);
    }
    if wrong {
        date = kit::with_error(date, Some(&"This is not a date. Write it like 2027-03-31.".to_owned()));
    }
    let result = ui::node("Form.Description", json!({"title": "Week Number", "text": result}), vec![]);
    view.finish(state, "Find Week Number", ui::node("Form", json!({"actionIds": actions}), vec![date, result]))
}

pub async fn handle(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let today = || json!(Now::read().today().to_string());
    match op {
        "extension:run-command" => {
            state["date"] = today();
            Ok(form(state, preferences, false, false))
        }
        "extension:invoke-action" => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            match verb.as_str() {
                "change" => {
                    state["date"] = json!(kit::typed(payload, "value"));
                    Ok(form(state, preferences, false, false))
                }
                "show" => {
                    state["date"] = json!(kit::typed(payload, "date"));
                    let wrong = parse(ui::text(state, "date")).is_none();
                    Ok(form(state, preferences, false, wrong))
                }
                "today" => {
                    state["date"] = today();
                    Ok(form(state, preferences, true, false))
                }
                "copy" => ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Week number copied").await,
                "settings" => kit::open_settings(ctx).await,
                _ => Ok(form(state, preferences, false, false)),
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::tests::now;

    #[test]
    fn weeks_around_the_new_year() {
        let of = |date: &str, start: &str| week(date.parse().unwrap(), &json!({"weekStart": start}));
        for (date, monday, sunday, saturday) in [
            ("2016-01-01", 53, 52, 52),
            ("2016-01-02", 53, 52, 1),
            ("2016-01-03", 53, 1, 1),
            ("2016-01-04", 1, 1, 1),
            ("2026-12-24", 52, 51, 51),
            ("2027-01-01", 53, 52, 52),
            ("2024-12-31", 1, 52, 52),
        ] {
            assert_eq!((of(date, "Monday"), of(date, "Sunday"), of(date, "Saturday")), (monday, sunday, saturday), "{date}");
        }
        assert_eq!(week("2026-12-24".parse().unwrap(), &Value::Null), 52);
    }

    #[test]
    fn the_menu_follows_the_settings() {
        let now = now("2026-12-24T10:00:00Z", "UTC");
        let of = |preferences: Value| {
            let menu = menu(&preferences, now);
            (menu.title, menu.icon)
        };
        let usual = json!({"icon": "progress", "prefix": "Week ", "weekNumberText": true, "suffix": ""});
        assert_eq!(of(usual), ("Week 52".into(), "resources/tray/progress-11.png".into()));
        let number = json!({"icon": "number-16", "prefix": "", "weekNumberText": false, "suffix": ""});
        assert_eq!(of(number), (String::new(), "resources/tray/week-52.png".into()));
        assert_eq!(of(json!({"icon": "", "prefix": "KW", "suffix": "!"})), ("KW52!".into(), String::new()));
    }

    #[test]
    fn dates_are_read_strictly() {
        assert!(parse(" 2027-03-31 ").is_some());
        for bad in ["", "2027-02-29", "31.03.2027", "сегодня", "99999-01-01", "2027-3"] {
            assert!(parse(bad).is_none(), "{bad}");
        }
    }
}
