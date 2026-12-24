//! Big Day Countdown: the time left until one day from the settings.
use crate::{
    clock::{self, Now},
    kit,
};
use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, NaiveTime};
use chrono_tz::Tz;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

/// A date, optionally with a time: "2027-06-12" or "2027-06-12 15:30".
fn parse(text: &str, zone: Tz) -> Option<DateTime<Tz>> {
    let text = text.trim().replace('T', " ");
    let wall = NaiveDateTime::parse_from_str(&text, "%Y-%m-%d %H:%M")
        .or_else(|_| NaiveDate::parse_from_str(&text, "%Y-%m-%d").map(|date| date.and_time(NaiveTime::MIN)))
        .ok()?;
    (1..=9999).contains(&wall.year()).then(|| clock::at(zone, wall))
}

/// 1234567 as "1,234,567".
fn grouped(number: i64) -> String {
    let digits = number.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

fn screen(preferences: &Value, now: Now, state: &mut Value) -> Value {
    let name = ui::clean_line(ui::text(preferences, "bigDayName"), 200);
    let typed = ui::clean_line(ui::text(preferences, "bigDayDate"), 100);
    let day = parse(&typed, now.zone);
    let mut view = View::default();
    let mut root = match day {
        _ if name.is_empty() || typed.is_empty() => {
            json!({"markdown": "# Set up your countdown\n\nEnter the name and the date of your big day in the settings."})
        }
        None => json!({"markdown": format!(
            "# The date is not readable\n\n“{}” is not a date. Write it in the settings like 2027-06-12, or 2027-06-12 15:30.",
            ui::escape_markdown(&typed)
        )}),
        Some(day) if day <= now.utc => json!({"markdown": format!(
            "# 🎉 {}\n\n**{}**\n\nThe day has arrived or passed.",
            ui::escape_markdown(&name),
            day.format("%-d %B %Y")
        )}),
        Some(day) => {
            let left = day.with_timezone(&chrono::Utc) - now.utc;
            let days = left.num_days();
            let clock = format!("{days}d {}h {}m {}s", left.num_hours() % 24, left.num_minutes() % 60, left.num_seconds() % 60);
            json!({"markdown": format!(
                "# ⏰ {}\n\n**{}**\n\n## {} {} left\n\n**{clock}**",
                ui::escape_markdown(&name),
                day.format("%-d %B %Y"),
                grouped(days),
                if days == 1 { "day" } else { "days" }
            )})
        }
    };
    let action = kit::fixed(&mut view, "Open Settings", "settings", Value::Null);
    root["actionIds"] = json!([action]);
    let mut detail = ui::node("Detail", root, vec![]);
    if let Some(day) = day.filter(|day| *day > now.utc && !name.is_empty()) {
        let left = day.with_timezone(&chrono::Utc) - now.utc;
        detail["metadata"] = kit::metadata("Detail", &[
            ("Event", name),
            ("Date", day.format("%-d %B %Y").to_string()),
            ("", String::new()),
            ("Days Left", grouped(left.num_days())),
            ("Hours Left", grouped(left.num_hours())),
            ("Minutes Left", grouped(left.num_minutes())),
        ]);
    }
    view.finish(state, "Big Day Countdown", detail)
}

pub async fn handle(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let settings = op == "extension:invoke-action" && ui::route(state, payload).is_some();
    match op {
        _ if settings => kit::open_settings(ctx).await,
        "extension:dispose-session" => Ok(sdk::unchanged()),
        _ => {
            let view = screen(&payload["preferences"], Now::read(), state);
            // A day in the past or a missing setting looks the same every second.
            if op == "extension:refresh-session" && state["shown"] == view["root"] {
                return Ok(sdk::unchanged());
            }
            state["shown"] = view["root"].clone();
            Ok(view)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::tests::now;

    fn text(date: &str, name: &str) -> String {
        let now = now("2026-12-24T19:30:15Z", "Asia/Almaty");
        let view = screen(&json!({"bigDayDate": date, "bigDayName": name}), now, &mut json!({}));
        view["root"]["props"]["markdown"].as_str().unwrap().to_owned()
    }

    #[test]
    fn the_countdown_ends_at_local_midnight() {
        // It is already 25 December in Almaty.
        assert!(text("2026-12-26", "Той 💍").contains("## 0 days left\n\n**0d 23h 29m 45s**"));
        assert!(text("2026-12-27 00:31", "A").contains("**2d 0h 0m 45s**"));
        assert!(text("2026-12-27", "A").contains("## 1 day left"));
        assert!(text("2026-12-25", "A").contains("arrived or passed"));
        assert!(text("2030-01-01", "A").contains("## 1,102 days left"));
    }

    #[test]
    fn bad_settings_are_explained() {
        assert!(text("", "A").contains("Set up your countdown"));
        assert!(text("2027-01-01", " ").contains("Set up your countdown"));
        assert!(text("12/06/2027 *", "A").contains("“12/06/2027 \\*” is not a date"));
        assert!(text("2027-01-01", "*x*").contains("\\*x\\*"));
    }

    #[test]
    fn large_numbers_are_grouped() {
        let shown = [0, 999, 1000, 1_234_567].map(grouped);
        assert_eq!(shown, ["0", "999", "1,000", "1,234,567"]);
    }
}
