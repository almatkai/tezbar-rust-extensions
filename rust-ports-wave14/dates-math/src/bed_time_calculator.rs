//! Bed Time Calculator: bedtimes and alarm times that end a whole number of sleep cycles.
use chrono::{Local, Timelike};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// Minutes most people need to fall asleep, and the length of one sleep cycle.
const FALL_ASLEEP: u32 = 15;
const CYCLE: u32 = 90;
const DAY: u32 = 24 * 60;

const HOURS: [&str; 12] = ["one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve"];

fn number(word: &str) -> Option<u32> {
    if let Some(at) = HOURS.iter().position(|w| *w == word) {
        return Some(at as u32 + 1);
    }
    match word {
        "a" | "an" => Some(1),
        "quarter" => Some(15),
        "twenty" => Some(20),
        "half" | "thirty" => Some(30),
        _ => (word.len() <= 4 && !word.is_empty() && word.bytes().all(|b| b.is_ascii_digit())).then(|| word.parse().ok()).flatten(),
    }
}

/// "2 hours 30 minutes", "1h30m", "half an hour", "an hour and a half".
fn duration(text: &str) -> Option<u32> {
    match text.trim() {
        "half an hour" | "half hour" => return Some(30),
        "an hour and a half" => return Some(90),
        _ => {}
    }
    let mut spaced = String::new();
    let mut digit = false;
    for c in text.chars() {
        if c.is_ascii_digit() != digit && !spaced.is_empty() {
            spaced.push(' ');
        }
        digit = c.is_ascii_digit();
        spaced.push(c);
    }
    let words: Vec<&str> = spaced.split_whitespace().filter(|w| *w != "and").collect();
    if words.is_empty() || !words.len().is_multiple_of(2) {
        return None;
    }
    words.chunks(2).try_fold(0u32, |sum, pair| {
        let unit = match pair[1] {
            "h" | "hr" | "hrs" | "hour" | "hours" => 60,
            "m" | "min" | "mins" | "minute" | "minutes" => 1,
            _ => return None,
        };
        sum.checked_add(number(pair[0])? * unit)
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Part {
    Unknown,
    Morning,
    Afternoon,
    Night,
}

fn on_clock(hour: u32, minute: u32, part: Part) -> Option<u32> {
    if minute > 59 || hour > 24 || (hour == 24 && minute > 0) {
        return None;
    }
    let hour = match part {
        Part::Unknown => hour % 24,
        _ if hour > 12 => return None,
        Part::Morning => hour % 12,
        Part::Afternoon => hour % 12 + 12,
        Part::Night if hour == 12 || hour < 6 => hour % 12,
        Part::Night => hour + 12,
    };
    Some(hour * 60 + minute)
}

/// Minutes after midnight. `now` is needed for "in 2 hours".
fn parse_time(input: &str, now: u32) -> Option<u32> {
    if input.len() > 200 {
        return None;
    }
    let lower = input.to_lowercase().replace("a.m.", "am").replace("p.m.", "pm").replace("a.m", "am").replace("p.m", "pm");
    let mut text = lower.split_whitespace().filter(|w| !matches!(*w, "o'clock" | "o’clock" | "tomorrow" | "today")).collect::<Vec<_>>().join(" ");
    for lead in ["at ", "around ", "about ", "by "] {
        text = text.strip_prefix(lead).unwrap_or(&text).to_owned();
    }
    match text.as_str() {
        "now" => return Some(now),
        "noon" | "midday" => return Some(DAY / 2),
        "midnight" => return Some(0),
        _ => {}
    }
    if let Some(rest) = text.strip_prefix("in ") {
        return duration(rest).map(|minutes| (now + minutes) % DAY);
    }
    let endings = [
        ("in the morning", Part::Morning), ("in the afternoon", Part::Afternoon), ("in the evening", Part::Afternoon),
        ("at night", Part::Night), ("tonight", Part::Night), ("am", Part::Morning), ("pm", Part::Afternoon),
        ("a", Part::Morning), ("p", Part::Afternoon),
    ];
    let (clock, part) = endings
        .iter()
        .find_map(|(end, part)| {
            let head = text.strip_suffix(end)?.trim_end();
            let separate = head.len() < text.len() - end.len() || head.ends_with(|c: char| c.is_ascii_digit());
            (separate && !head.is_empty()).then_some((head, *part))
        })
        .unwrap_or((text.as_str(), Part::Unknown));

    let words: Vec<&str> = clock.split(' ').collect();
    if let [amount, way @ ("past" | "after" | "to" | "before"), hour] = words[..] {
        let (amount, base) = (number(amount)?, on_clock(number(hour)?, 0, part)?);
        return (amount < 60).then(|| if matches!(way, "past" | "after") { base + amount } else { (base + DAY - amount) % DAY });
    }
    if let [hour] = words[..] {
        if let Some(at) = HOURS.iter().position(|w| *w == hour) {
            return on_clock(at as u32 + 1, 0, part);
        }
    }
    let clock = clock.replace(['h', '.', ' '], ":");
    let clock = clock.trim_end_matches(':');
    let parts: Vec<&str> = clock.split(':').collect();
    if parts.iter().any(|p| p.is_empty() || p.len() > 4 || !p.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    let value = |digits: &str| digits.parse::<u32>().ok();
    match parts[..] {
        [all] if all.len() > 2 => {
            let (hour, minute) = all.split_at(all.len() - 2);
            on_clock(value(hour)?, value(minute)?, part)
        }
        [hour] => on_clock(value(hour)?, 0, part),
        [hour, minute] if hour.len() < 3 && minute.len() == 2 => on_clock(value(hour)?, value(minute)?, part),
        [hour, minute, second] if hour.len() < 3 && minute.len() == 2 && second.len() == 2 && value(second)? < 60 => {
            on_clock(value(hour)?, value(minute)?, part)
        }
        _ => None,
    }
}

fn clock(minutes: u32) -> String {
    let (hour, minute) = (minutes / 60 % 24, minutes % 60);
    let shown = if hour % 12 == 0 { 12 } else { hour % 12 };
    format!("{shown}:{minute:02} {}", if hour < 12 { "AM" } else { "PM" })
}

fn length(minutes: u32) -> String {
    match minutes % 60 {
        0 => format!("{}h", minutes / 60),
        rest => format!("{}h {rest}m", minutes / 60),
    }
}

fn quality(cycles: u32) -> (&'static str, &'static str, &'static str) {
    match cycles {
        6.. => ("Optimal", "Star", "green"),
        5 => ("Great", "Star", "blue"),
        4 => ("Good", "Circle", "yellow"),
        3 => ("Light", "Circle", "orange"),
        2 => ("Nap", "Circle", "red"),
        _ => ("Minimal", "ExclamationMark", "red"),
    }
}

fn show(command: &str, payload: &Value, state: &mut Value) -> Value {
    let now = Local::now();
    let now = now.hour() * 60 + now.minute();
    let waking = command == "wake-up-at";
    let typed = ui::text(state, "query").trim().to_owned();
    let argument = match command {
        "sleep-at" => ui::text(&payload["argumentValues"], "sleepAtTime").trim(),
        "wake-up-at" => ui::text(&payload["argumentValues"], "wakeUpTime").trim(),
        _ => "now",
    };
    let wanted = if typed.is_empty() { argument } else { &typed };
    let list = |rows: Vec<Value>| {
        let placeholder = match command {
            "wake-up-at" => "Wake-up time, for example 7:30 AM or half past 7",
            "sleep-at" => "Bedtime, for example 11 PM or 23:15",
            _ => "Bedtime, or leave empty for now",
        };
        ui::node("List", json!({"searchBarPlaceholder": placeholder, "__hasServerSearch": true, "filtering": false}), rows)
    };
    let mut view = ui::View::default();
    let Some(base) = parse_time(wanted, now) else {
        let (title, hint) = if wanted.is_empty() {
            ("Enter a time", "For example 7:30 AM, 7am, 07:30, 0730 or noon")
        } else {
            ("That is not a time", "Try 7:30 AM, 7am, 07:30, 0730, half past 7 or in 2 hours")
        };
        let root = list(vec![ui::empty("List.EmptyView", title, hint, &[])]);
        return view.finish(state, "Bed Time Calculator", root);
    };

    let more = state["more"] == true;
    let mut rows = vec![];
    for cycles in (if more { 1 } else { 3 }..=6u32).rev() {
        let sleep = cycles * CYCLE;
        let time = if waking { (base + 2 * DAY - sleep - FALL_ASLEEP) % DAY } else { (base + FALL_ASLEEP + sleep) % DAY };
        let (time, sleep) = (clock(time), length(sleep));
        let detail = match waking {
            true => format!("Go to bed at {time} for {sleep} of sleep ({cycles} cycles)"),
            false => format!("Wake up at {time} after {sleep} of sleep ({cycles} cycles)"),
        };
        let ids = vec![view.action("Copy Time", "copy", time.as_str()), view.action("Copy Details", "copy", detail)];
        let (label, icon, color) = quality(cycles);
        let unit = if cycles == 1 { "cycle" } else { "cycles" };
        let mut row = ui::list_item(&format!("cycles-{cycles}"), &time, &format!("{cycles} {unit} · {sleep}"), None, ids);
        row["props"]["icon"] = json!({"source": icon, "tintColor": color});
        row["props"]["accessories"] = json!([{"tag": {"value": label, "color": color}}]);
        rows.push(row);
    }
    let title = match (waking, wanted) {
        (true, _) => format!("To wake up at {}, go to bed at", clock(base)),
        (_, "now") => format!("Going to bed now ({}), wake up at", clock(base)),
        _ => format!("Going to bed at {}, wake up at", clock(base)),
    };
    let mut section = ui::section(&title, rows);
    section["props"]["subtitle"] = json!(match waking {
        true => format!("{FALL_ASLEEP} minutes to fall asleep included"),
        false => format!("Asleep at about {}", clock(base + FALL_ASLEEP)),
    });
    let mut sections = vec![section];
    if !more {
        let title = if waking { "Show More Bedtimes" } else { "Show More Wake Times" };
        let ids = vec![view.action(title, "more", Value::Null)];
        sections.push(ui::section("Short sleep", vec![ui::list_item("more", title, "One or two cycles", None, ids)]));
    }
    view.finish(state, "Bed Time Calculator", list(sections))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({"query": "", "more": false});
            Ok(show(command, payload, state))
        }
        "extension:search-text-changed" => {
            state["query"] = json!(ui::clean_line(ui::text(payload, "searchText"), 300));
            Ok(show(command, payload, state))
        }
        // Only "now" moves on by itself.
        "extension:refresh-session" if command == "sleep-now" && ui::text(state, "query").trim().is_empty() => {
            Ok(show(command, payload, state))
        }
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, data)) if verb == "copy" => {
                ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied to clipboard").await
            }
            Some((verb, _)) if verb == "more" => {
                state["more"] = json!(true);
                Ok(show(command, payload, state))
            }
            _ => Ok(show(command, payload, state)),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_read_in_many_ways() {
        let at = |h: u32, m: u32| Some(h * 60 + m);
        for (text, expected) in [
            ("7:30 AM", at(7, 30)), ("7am", at(7, 0)), ("07:30", at(7, 30)), ("0730", at(7, 30)), ("730pm", at(19, 30)),
            ("23:15", at(23, 15)), ("7", at(7, 0)), ("12am", at(0, 0)), ("12 p", at(12, 0)), ("12p", at(12, 0)), ("noon", at(12, 0)),
            ("Midnight", at(0, 0)), ("half past 7", at(7, 30)), ("quarter to eight pm", at(19, 45)), ("10 past 11 pm", at(23, 10)),
            ("5 to 12am", at(23, 55)), ("7 in the evening", at(19, 0)), ("11 at night", at(23, 0)), ("1 at night", at(1, 0)),
            ("at 7 o'clock", at(7, 0)), ("19h30", at(19, 30)), ("7h", at(7, 0)), ("7.30 p.m.", at(19, 30)), ("24:00", at(0, 0)),
            ("tomorrow at 6am", at(6, 0)), ("now", at(23, 0)), ("in 2 hours", at(1, 0)), ("in 1h30m", at(0, 30)),
            ("in half an hour", at(23, 30)), ("in an hour and 5 minutes", at(0, 5)), ("seven", at(7, 0)), ("7:30:15", at(7, 30)),
        ] {
            assert_eq!(parse_time(text, 23 * 60), expected, "{text}");
        }
        for text in ["", "soon", "25:00", "7:60", "13pm", "семь", "🙂", ":", "7:3", "in", "in 5", "in 99999 hours", "12345", "am", "half past", "24:30", "a"] {
            assert_eq!(parse_time(text, 0), None, "{text}");
        }
        assert_eq!(parse_time(&"7".repeat(5000), 0), None);
    }

    #[test]
    fn times_are_written_for_people() {
        assert_eq!((clock(0), clock(720), clock(DAY + 5)), ("12:00 AM".into(), "12:00 PM".into(), "12:05 AM".into()));
        assert_eq!((length(540), length(450)), ("9h".into(), "7h 30m".into()));
    }
}
