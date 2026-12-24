//! Durations as people type them, clock times, and the hours of a time entry.
use crate::shared;
use chrono::{DateTime, NaiveTime, Timelike, Utc};
use serde_json::Value;
use tezbar_port_kit::ui;

const DAY: i64 = 24 * 60;

/// "noon", "5p", "5:30 pm" or "17:30".
pub fn clock(text: &str) -> Option<NaiveTime> {
    let text = text.trim().to_lowercase();
    match text.as_str() {
        "noon" => return NaiveTime::from_hms_opt(12, 0, 0),
        "midnight" => return Some(NaiveTime::MIN),
        _ => {}
    }
    let body = text.trim_end_matches('m');
    let (body, afternoon) = match (body.strip_suffix('a'), body.strip_suffix('p')) {
        (Some(body), _) => (body.trim_end(), Some(false)),
        (_, Some(body)) => (body.trim_end(), Some(true)),
        _ => (text.as_str(), None),
    };
    let (hour, minute) = match body.split_once(':') {
        Some((hour, minute)) if minute.len() == 2 => (hour, minute),
        Some(_) => return None,
        // A bare number is a time only with "am" or "pm".
        None if afternoon.is_some() => (body, "0"),
        None => return None,
    };
    if hour.is_empty() || hour.len() > 2 || !format!("{hour}{minute}").bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let hour: u32 = hour.parse().ok()?;
    let hour = match afternoon {
        Some(_) if !(1..=12).contains(&hour) => return None,
        Some(afternoon) => hour % 12 + if afternoon { 12 } else { 0 },
        None => hour,
    };
    NaiveTime::from_hms_opt(hour, minute.parse().ok()?, 0)
}

fn minute_of_day(time: NaiveTime) -> i64 {
    i64::from(time.hour()) * 60 + i64::from(time.minute())
}

/// Minutes from `start` to `end`. An end before the start is on the next day.
pub fn between(start: NaiveTime, end: NaiveTime) -> i64 {
    (minute_of_day(end) - minute_of_day(start)).rem_euclid(DAY)
}

/// "1:30", "1h 30m", "45 min" or "1.5" (hours), in minutes.
fn term(text: &str) -> Option<i64> {
    if let Some((hours, minutes)) = text.split_once(':') {
        let digits = |s: &str| !s.is_empty() && s.len() <= 4 && s.bytes().all(|b| b.is_ascii_digit());
        if !digits(hours) || !digits(minutes) || minutes.len() != 2 {
            return None;
        }
        return Some(hours.parse::<i64>().ok()? * 60 + minutes.parse::<i64>().ok()?);
    }
    let mut rest = text.trim();
    let mut total = 0;
    let mut last = 0;
    while !rest.is_empty() {
        let end = rest.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(rest.len());
        let (number, tail) = rest.split_at(end);
        let tail = tail.trim_start();
        let end = tail.find(|c: char| !c.is_alphabetic()).unwrap_or(tail.len());
        let (unit, tail) = tail.split_at(end);
        if number.is_empty() || number.len() > 8 || number.ends_with('.') {
            return None;
        }
        let value: f64 = number.parse().ok().filter(|v| *v < 10_000.0)?;
        let step = match unit {
            "h" | "hr" | "hrs" | "hour" | "hours" => 1,
            "m" | "min" | "mins" | "minute" | "minutes" if !number.contains('.') => 2,
            "" if last == 0 && tail.is_empty() => 1,
            _ => return None,
        };
        // Hours come before minutes, each at most once.
        if step <= last {
            return None;
        }
        last = step;
        total += if step == 1 { (value * 60.0).round() as i64 } else { value as i64 };
        rest = tail.trim_start();
    }
    (last > 0).then_some(total)
}

/// A duration in minutes. Understands sums ("1h + 15m - 5m") and "since 7:30a" / "until 5pm".
pub fn duration(text: &str, now: NaiveTime) -> Option<i64> {
    let text = text.trim().to_lowercase();
    if text.is_empty() || text.len() > 200 {
        return None;
    }
    let mut total = 0;
    let mut sign = 1;
    let mut rest = text.as_str();
    loop {
        let end = rest.find(['+', '-']).unwrap_or(rest.len());
        let (part, tail) = rest.split_at(end);
        let part = part.trim();
        let minutes = if let Some(from) = part.strip_prefix("since ") {
            near(between(clock(from)?, now))?
        } else if let Some(until) = part.strip_prefix("until ") {
            near(between(now, clock(until)?))?
        } else {
            term(part)?
        };
        total += sign * minutes;
        let Some(next) = tail.chars().next() else { break };
        sign = if next == '+' { 1 } else { -1 };
        rest = &tail[1..];
    }
    (total >= 0).then_some(total)
}

/// "since 11pm" at 1am means two hours. "since 5pm" at 4pm is a mistake, not 23 hours.
fn near(minutes: i64) -> Option<i64> {
    (minutes <= DAY / 2).then_some(minutes)
}

pub fn format(hours: f64, hours_minutes: bool) -> String {
    let hours = if hours.is_finite() { hours.clamp(0.0, 1e6) } else { 0.0 };
    if hours_minutes {
        let minutes = (hours * 60.0).round() as i64;
        format!("{}:{:02}", minutes / 60, minutes % 60)
    } else {
        format!("{hours:.2}")
    }
}

/// The hours of an entry. The service normally says; a timer that just started, and an entry
/// that only has its clock times, are worked out here, also across midnight.
pub fn hours(entry: &Value, now: DateTime<Utc>) -> f64 {
    let told = entry["hours"].as_f64().unwrap_or(0.0);
    if told > 0.0 {
        return told;
    }
    if entry["is_running"] == true {
        let before = entry["hours_without_timer"].as_f64().unwrap_or(0.0).max(0.0);
        let running = shared::local(ui::text(entry, "timer_started_at"))
            .map_or(0, |at| (now - at.with_timezone(&Utc)).num_seconds().max(0));
        return before + running as f64 / 3600.0;
    }
    match (clock(ui::text(entry, "started_time")), clock(ui::text(entry, "ended_time"))) {
        (Some(start), Some(end)) => between(start, end) as f64 / 60.0,
        _ => 0.0,
    }
}

/// The sum is taken before rounding, so three entries of 20 minutes make one hour.
pub fn total(entries: &[Value], now: DateTime<Utc>) -> f64 {
    entries.iter().map(|entry| hours(entry, now)).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn at(hour: u32, minute: u32) -> NaiveTime {
        NaiveTime::from_hms_opt(hour, minute, 0).unwrap()
    }

    #[test]
    fn typed_durations() {
        for (text, minutes) in [
            ("20m", 20), ("90 min", 90), ("45 minutes", 45), ("1h", 60), ("2 hours", 120),
            ("3 hour", 180), ("1.5h", 90), ("0.5 hours", 30), (".25h", 15), (".5", 30), ("1.5", 90),
            ("1h30m", 90), ("2h 15m", 135), ("1:30", 90), ("2:05", 125), ("  1H  ", 60), ("0", 0),
            ("1.5 + 0.5", 120), ("1.5 - 0.5h", 60), ("5m+2h", 125), ("2h- 1h30m", 30),
            ("1+1+2", 240), ("1+15m-5m", 70), ("1-15m-5m", 40), ("10m-5m+1h", 65),
        ] {
            assert_eq!(duration(text, at(12, 0)), Some(minutes), "{text}");
        }
        for text in [
            "", "abc", "h", ":", "1:", "1-2", "1:5", "1h2h", "30m1h", "1.5m", "+", "1+", "1.", "..",
            "час", "🎉", "since", "since later", "1h 30", "99999999999999999999h", "-5m",
        ] {
            assert_eq!(duration(text, at(12, 0)), None, "{text}");
        }
        assert_eq!(duration(&"1+".repeat(5000), at(12, 0)), None);
    }

    #[test]
    fn durations_from_the_clock() {
        for (text, now, minutes) in [
            ("since 7:30a", at(8, 30), Some(60)),
            ("since noon", at(13, 0), Some(60)),
            ("since 1pm", at(14, 0), Some(60)),
            ("until 5:00p", at(16, 0), Some(60)),
            ("until 5p", at(16, 0), Some(60)),
            ("since 11pm", at(1, 0), Some(120)),
            ("until 1am", at(23, 0), Some(120)),
            ("since 5pm", at(16, 0), None),
            ("since 9am - 30m", at(12, 0), Some(150)),
        ] {
            assert_eq!(duration(text, now), minutes, "{text}");
        }
    }

    #[test]
    fn clock_times() {
        for (text, time) in [
            ("12a", at(0, 0)), ("12:30pm", at(12, 30)), ("5:05 PM", at(17, 5)), ("17:05", at(17, 5)),
            ("midnight", at(0, 0)), ("8:00am", at(8, 0)),
        ] {
            assert_eq!(clock(text), Some(time), "{text}");
        }
        for text in ["", "5", "13pm", "0am", "24:00", "5:5pm", "m", "pm", "+5pm", "٥pm"] {
            assert_eq!(clock(text), None, "{text}");
        }
    }

    #[test]
    fn entries_across_midnight_total_correctly() {
        let now: DateTime<Utc> = "2026-03-06T01:30:00Z".parse().unwrap();
        let ended = json!({"started_time": "11:00pm", "ended_time": "1:00am", "hours": null});
        assert_eq!(hours(&ended, now), 2.0);
        let wrong_way = json!({"started_time": "23:15", "ended_time": "00:45", "hours": -22.5});
        assert_eq!(hours(&wrong_way, now), 1.5);
        let running = json!({"is_running": true, "hours": 0, "hours_without_timer": 0.5,
                             "timer_started_at": "2026-03-05T23:30:00Z"});
        assert_eq!(hours(&running, now), 2.5);
        let told = json!({"started_time": "11:00pm", "ended_time": "1:00am", "hours": 2.0});
        assert_eq!(total(&[ended, wrong_way, running, told], now), 8.0);
        assert_eq!(hours(&json!({}), now), 0.0);
    }

    #[test]
    fn totals_are_rounded_once() {
        let entry = json!({"hours": 1.0 / 3.0});
        let sum = total(&[entry.clone(), entry.clone(), entry], Utc::now());
        assert_eq!(format(sum, true), "1:00");
        assert_eq!(format(sum, false), "1.00");
        assert_eq!(format(1.995, true), "2:00");
        assert_eq!(format(25.5, true), "25:30");
        assert_eq!(format(f64::NAN, true), "0:00");
    }
}
