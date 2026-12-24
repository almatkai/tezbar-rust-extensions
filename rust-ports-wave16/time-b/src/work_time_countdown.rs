//! Work Time Countdown: the rest of the workday in the menu bar.
use crate::{clock::Now, tray::Menu};
use chrono::{Datelike, Timelike, Weekday};
use serde_json::Value;
use tezbar_port_kit::ui;

const BAR: u32 = 20;

/// "9" or "9:30" in minutes after midnight.
fn minutes(text: &str, default: u32) -> u32 {
    let (hour, minute) = text.trim().split_once(':').unwrap_or((text.trim(), "0"));
    match (hour.parse::<u32>(), minute.parse::<u32>()) {
        (Ok(hour), Ok(minute)) if hour < 24 && minute < 60 => hour * 60 + minute,
        _ => default,
    }
}

fn duration(minutes: u32) -> String {
    match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("{minutes}m"),
        (hours, 0) => format!("{hours}h"),
        (hours, minutes) => format!("{hours}h {minutes}m"),
    }
}

pub fn menu(preferences: &Value, now: Now) -> Menu {
    let mut menu = Menu::new("Work Time Countdown");
    let start = minutes(ui::text(preferences, "startHour"), 9 * 60);
    let end = minutes(ui::text(preferences, "endHour"), 19 * 60);
    let local = now.local();
    let time = local.hour() * 60 + local.minute();
    let hours = format!("Workday: {}:{:02} to {}:{:02}", start / 60, start % 60, end / 60, end % 60);
    let weekend = matches!(local.weekday(), Weekday::Sat | Weekday::Sun) && preferences["includeWeekends"] != true;
    menu.icon = "resources/tray/clock.png".into();
    if weekend {
        menu.label("No countdown on weekends");
    } else if !(start..end).contains(&time) {
        menu.label("Outside working hours");
    } else {
        let (left, done) = (end - time, time - start);
        let share = done * 100 / (end - start);
        let filled = (done * BAR / (end - start)) as usize;
        menu.title = duration(left);
        menu.tooltip = format!("{} of work left", menu.title);
        menu.icon = match left {
            0..=59 => "resources/tray/red.png",
            60..=119 => "resources/tray/orange.png",
            120..=179 => "resources/tray/yellow.png",
            _ => "resources/tray/clock.png",
        }
        .into();
        menu.label(&format!("{} left", menu.title));
        menu.label(&format!("{}{} {share}%", "■".repeat(filled), "□".repeat(BAR as usize - filled)));
    }
    menu.label(&hours);
    menu.separator();
    menu.settings();
    menu
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::tests::now;
    use serde_json::json;

    fn at(time: &str, preferences: Value) -> (String, String) {
        let menu = menu(&preferences, now(&format!("{time}:00+05:00"), "Asia/Almaty"));
        (menu.title, menu.icon.rsplit('/').next().unwrap().to_owned())
    }

    #[test]
    fn the_title_counts_down_and_the_icon_warns() {
        // 24 December 2026 is a Thursday.
        for (time, title, icon) in [
            ("08:59", "", "clock.png"),
            ("09:00", "10h", "clock.png"),
            ("16:01", "2h 59m", "yellow.png"),
            ("17:30", "1h 30m", "orange.png"),
            ("18:59", "1m", "red.png"),
            ("19:00", "", "clock.png"),
        ] {
            let day = format!("2026-12-24T{time}");
            assert_eq!(at(&day, json!({"startHour": "9", "endHour": "19"})), (title.into(), icon.into()), "{time}");
        }
        assert_eq!(at("2026-12-24T17:00", json!({"startHour": "9:30", "endHour": "17:30"})).0, "30m");
    }

    #[test]
    fn weekends_and_odd_settings() {
        assert_eq!(at("2026-12-26T12:00", json!({"includeWeekends": false})).0, "");
        assert_eq!(at("2026-12-26T12:00", json!({"includeWeekends": true})).0, "7h");
        // Unusable values count as the usual hours.
        assert_eq!(at("2026-12-24T12:00", json!({"startHour": "x", "endHour": "99:99"})).0, "7h");
        assert_eq!(at("2026-12-24T12:00", json!({"startHour": "20", "endHour": "10"})).0, "");
    }
}
