use crate::{accepted, copy, message, pref_flag, ACTION, RUN};
use chrono::{Datelike, Duration, Local, Months, NaiveDate};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

#[derive(Default)]
pub struct Adapter;

fn week_number(start: NaiveDate, monday: bool) -> u32 {
    if monday {
        return start.iso_week().week();
    }
    let jan = NaiveDate::from_ymd_opt(start.year(), 1, 1).expect("year of a valid date");
    let first_sunday = (7 - jan.weekday().num_days_from_sunday()) % 7;
    1 + (start.ordinal0() - first_sunday) / 7
}

fn month_grid(month: NaiveDate, monday: bool) -> Result<Vec<[NaiveDate; 7]>, String> {
    let day_index = |date: NaiveDate| {
        if monday {
            date.weekday().num_days_from_monday()
        } else {
            date.weekday().num_days_from_sunday()
        }
    };
    let mut start = month
        .checked_sub_signed(Duration::days(i64::from(day_index(month))))
        .ok_or("Calendar is outside the supported date range")?;
    let next_month = month
        .checked_add_months(Months::new(1))
        .ok_or("Calendar is outside the supported date range")?;
    let mut weeks = Vec::with_capacity(6);
    while start < next_month {
        let end = start
            .checked_add_signed(Duration::days(7))
            .ok_or("Calendar is outside the supported date range")?;
        weeks.push(std::array::from_fn(|i| start + Duration::days(i as i64)));
        start = end;
    }
    Ok(weeks)
}

fn render_month(month: NaiveDate, today: NaiveDate, prefs: &Value) -> Result<String, String> {
    let monday = prefs["weekStart"] != "0";
    let show_weeks = pref_flag(prefs, "showWeeks", true);
    let wide = prefs["viewMode"] != "0";
    let mut days = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"];
    if monday {
        days.rotate_left(1);
    }
    let mut text = format!("# {}\n\n", month.format("%B %Y"));
    let weeks = month_grid(month, monday)?;
    if wide {
        let week_title = if show_weeks { " **#** |" } else { "" };
        let rules = " :---: |".repeat(if show_weeks { 8 } else { 7 });
        text.push_str(&format!(
            "|{week_title} **{}** |\n|{rules}\n",
            days.join("** | **")
        ));
        for week in weeks {
            text.push('|');
            if show_weeks {
                text.push_str(&format!(" **{}** |", week_number(week[0], monday)));
            }
            for day in week {
                if day.month() != month.month() {
                    text.push_str("   |");
                } else if day == today {
                    text.push_str(&format!(" **\u{2022} {}** |", day.day()));
                } else {
                    text.push_str(&format!(" {} |", day.day()));
                }
            }
            text.push('\n');
        }
    } else {
        // A preformatted block preserves the compact calendar's columns in GPUI.
        text.push_str("```text\n");
        if show_weeks {
            text.push_str(" #   ");
        }
        text.push_str(&format!(" {}\n", days.join(" ")));
        for week in weeks {
            if show_weeks {
                text.push_str(&format!("{:>2}   ", week_number(week[0], monday)));
            }
            for day in week {
                if day.month() != month.month() {
                    text.push_str("    ");
                } else if day == today {
                    text.push_str(&format!("\u{2022}{:>2} ", day.day()));
                } else {
                    text.push_str(&format!("{:>3} ", day.day()));
                }
            }
            text.push('\n');
        }
        text.push_str("```\n");
    }
    Ok(text)
}

fn start(date: NaiveDate) -> NaiveDate {
    date.with_day(1).expect("month start")
}

fn render(month: NaiveDate, today: NaiveDate, state: &Value) -> CoreResult {
    let id = state["id"].as_str().ok_or("Calendar session is closed")?;
    let actions = [
        ("current", "Current Month", Some(("c", &[][..]))),
        ("copy", "Copy to Clipboard", None),
        ("previous", "Previous Month", Some(("[", &[][..]))),
        ("next", "Next Month", Some(("]", &[][..]))),
        ("previous-year", "Previous Year", Some((",", &[][..]))),
        ("next-year", "Next Year", Some((".", &[][..]))),
        (
            "settings",
            "Open Extension Preferences",
            Some((",", &["cmd", "shift"][..])),
        ),
    ]
    .map(|(name, title, shortcut)| {
        let mut action = json!({"id":format!("{id}:{name}"),"title":title,"kind":"callback"});
        if let Some((key, modifiers)) = shortcut {
            action["shortcut"] = json!({"key":key,"modifiers":modifiers});
        }
        action
    });
    let markdown = render_month(month, today, &state["preferences"])?;
    Ok(sdk::view(
        "Quick Calendar",
        json!({"type":"Detail","props":{"markdown":markdown}}),
        actions.to_vec(),
    ))
}

impl Extension for Adapter {
    fn id(&self) -> &'static str {
        "com.tezbar.native.calendar"
    }
    fn version(&self) -> &'static str {
        "0.1.0"
    }
    fn commands(&self) -> &'static [&'static str] {
        &["index"]
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        _command: &'a str,
        operation: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            let today = Local::now().date_naive();
            if operation == RUN {
                let month = start(today);
                *state = json!({"id":uuid::Uuid::new_v4().to_string(),"month":month.to_string(),
                    "preferences":payload["preferences"]});
                return render(month, today, state);
            }
            if operation != ACTION {
                return Ok(sdk::unchanged());
            }
            let Some((scope, action)) = payload["actionId"]
                .as_str()
                .and_then(|id| id.split_once(':'))
            else {
                return Ok(sdk::unchanged());
            };
            if state["id"] != scope {
                return Ok(sdk::unchanged());
            }
            let month = state["month"]
                .as_str()
                .ok_or("Calendar session is closed")?
                .parse::<NaiveDate>()
                .map_err(|e| e.to_string())?;
            let next = match action {
                "current" => Some(start(today)),
                "previous" => month.checked_sub_months(Months::new(1)),
                "next" => month.checked_add_months(Months::new(1)),
                "previous-year" => month.checked_sub_months(Months::new(12)),
                "next-year" => month.checked_add_months(Months::new(12)),
                "settings" => {
                    let opened = ctx
                        .host("host.settings.open", json!({"section":"extensions"}))
                        .await?;
                    if !accepted(&opened) {
                        return Err("Tezbar could not open Extensions settings.".into());
                    }
                    return Ok(sdk::unchanged());
                }
                "copy" => {
                    copy(ctx, &render_month(month, today, &state["preferences"])?).await?;
                    return Ok(message(render(month, today, state)?, "Copied to clipboard"));
                }
                _ => return Ok(sdk::unchanged()),
            }
            .ok_or("Calendar is outside the supported date range")?;
            let mut response = render(next, today, state)?;
            if action == "current" && next == month {
                response = message(response, "Current month is on screen");
            }
            state["month"] = json!(next.to_string());
            Ok(response)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }

    #[test]
    fn leap_month_grids_start_on_configured_weekday() {
        let feb = date("2024-02-01");
        let monday = month_grid(feb, true).unwrap();
        let sunday = month_grid(feb, false).unwrap();
        assert_eq!(monday[0][0], date("2024-01-29"));
        assert_eq!(sunday[0][0], date("2024-01-28"));
        assert!(monday.iter().flatten().any(|d| *d == date("2024-02-29")));
        assert!(sunday.iter().flatten().any(|d| *d == date("2024-02-29")));
    }

    #[test]
    fn year_boundary_week_numbers_and_display_preferences() {
        let jan = date("2016-01-01");
        let weeks = month_grid(jan, false).unwrap();
        assert_eq!(week_number(weeks[0][0], false), 52);
        assert_eq!(week_number(weeks[1][0], false), 1);
        assert_eq!(week_number(month_grid(jan, true).unwrap()[0][0], true), 53);
        let compact = render_month(jan, jan, &json!({"viewMode":"0","showWeeks":false})).unwrap();
        assert!(compact.contains("```text\n MON TUE WED THU FRI SAT SUN"));
        assert!(!compact.contains(" # "));
        assert!(compact.contains("\u{2022} 1"));
        let wide = render_month(jan, jan, &json!({"weekStart":"0"})).unwrap();
        assert!(wide.contains("| **#** | **SUN**"));
        assert!(wide.contains("| **52**"));
    }
}
