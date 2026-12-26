//! A task in one line: `Buy milk +Shopping #groceries @tomorrow 30m`.
use crate::kit::text;
use chrono::NaiveDate;
use serde_json::{json, Value};

/// Days as people write them.
pub mod due {
    use super::super::ahead;
    use chrono::{Datelike, NaiveDate};

    /// `2027-01-31` and nothing else.
    pub fn iso(raw: &str) -> Option<NaiveDate> {
        NaiveDate::parse_from_str(raw, "%Y-%m-%d").ok().filter(|day| day.format("%Y-%m-%d").to_string() == raw)
    }

    pub fn parse(raw: &str, today: NaiveDate) -> Option<NaiveDate> {
        let raw = raw.trim().to_lowercase();
        match raw.as_str() {
            "today" => return Some(today),
            "tomorrow" => return ahead(today, 1),
            "next week" => return ahead(today, 7),
            _ => {}
        }
        if let Some(day) = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"].iter().position(|name| *name == raw) {
            // Always one to come, so on a Friday "fri" is the next one.
            let distance = (day as u64 + 7 - u64::from(today.weekday().num_days_from_monday())) % 7;
            return ahead(today, if distance == 0 { 7 } else { distance });
        }
        if let Some(day) = iso(&raw) {
            return Some(day);
        }
        let (month, day) = raw.split_once('-')?;
        let number = |part: &str| (matches!(part.len(), 1 | 2) && part.bytes().all(|b| b.is_ascii_digit())).then(|| part.parse::<u32>().ok()).flatten();
        NaiveDate::from_ymd_opt(today.year(), number(month)?, number(day)?)
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct Parsed {
    pub title: String,
    /// Id and title.
    pub project: Option<(String, String)>,
    pub tags: Vec<(String, String)>,
    pub new_tags: Vec<String>,
    pub due: Option<NaiveDate>,
    /// Milliseconds.
    pub estimate: Option<f64>,
    /// Words that look like a project or a day but are none.
    pub unknown: Vec<String>,
}

/// Whole milliseconds as a JSON number without a fraction.
pub fn whole(ms: f64) -> Value {
    json!(ms.round().max(0.0) as u64)
}

/// `30m`, `1.5h`, `1h30m`
fn time(word: &str) -> Option<f64> {
    let (mut rest, mut total) = (word, 0.0);
    while !rest.is_empty() {
        let end = rest.find(|c: char| !c.is_ascii_digit() && c != '.')?;
        let (amount, unit) = rest.split_at_checked(end)?;
        if !amount.starts_with(|c: char| c.is_ascii_digit()) || amount.ends_with('.') {
            return None;
        }
        let amount: f64 = amount.parse().ok()?;
        total += amount * if unit.starts_with(['h', 'H']) { 3_600_000.0 } else if unit.starts_with(['m', 'M']) { 60_000.0 } else { return None };
        rest = unit.get(1..)?;
    }
    (total > 0.0 && total < 1e12).then_some(total)
}

/// How many of the first words are one time (`1h 30m`, `30 m`), and which.
fn times(words: &[&str]) -> Option<(usize, f64)> {
    let (mut used, mut total) = (0, 0.0);
    while let Some(word) = words.get(used) {
        let unit = words.get(used + 1).filter(|unit| unit.eq_ignore_ascii_case("h") || unit.eq_ignore_ascii_case("m"));
        if let Some(ms) = time(word) {
            total += ms;
            used += 1;
        } else if let Some(ms) = unit.and_then(|unit| time(&format!("{word}{unit}"))) {
            total += ms;
            used += 2;
        } else {
            break;
        }
    }
    (used > 0).then_some((used, total))
}

/// The project with the shortest name that begins like this. Spaces do not count.
fn project(name: &str, projects: &[Value]) -> Option<(String, String)> {
    let plain = |name: &str| name.to_lowercase().split_whitespace().collect::<String>();
    if name.chars().count() < 3 {
        return None;
    }
    let fitting = projects.iter().filter(|project| plain(text(project, "title")).starts_with(&plain(name)));
    fitting.min_by_key(|project| text(project, "title").chars().count()).map(|project| (text(project, "id").to_owned(), text(project, "title").to_owned()))
}

pub fn parse(input: &str, projects: &[Value], tags: &[Value], today: NaiveDate) -> Parsed {
    let words: Vec<&str> = input.split_whitespace().collect();
    let (mut parsed, mut title, mut at) = (Parsed::default(), vec![], 0);
    while let Some(word) = words.get(at) {
        let mut chars = word.chars();
        let (sign, name) = (chars.next().unwrap_or(' '), chars.as_str());
        // A project or a tag cannot be the first word; a title may well begin with "#1".
        match sign {
            '+' if at > 0 && !name.is_empty() => match project(name, projects) {
                Some(found) => parsed.project = Some(found),
                None => parsed.unknown.push((*word).to_owned()),
            },
            '#' if at > 0 && !name.is_empty() => {
                let same = |title: &str| title.to_lowercase() == name.to_lowercase();
                if let Some(tag) = tags.iter().find(|tag| same(text(tag, "title"))) {
                    let tag = (text(tag, "id").to_owned(), text(tag, "title").to_owned());
                    if !parsed.tags.contains(&tag) {
                        parsed.tags.push(tag);
                    }
                } else if !parsed.new_tags.iter().any(|title| same(title)) {
                    parsed.new_tags.push(name.to_owned());
                }
            }
            '@' | '!' if !name.is_empty() => {
                let day = due::parse(name, today);
                if day.is_none() {
                    parsed.unknown.push((*word).to_owned());
                }
                parsed.due = parsed.due.or(day);
            }
            _ => {
                if let Some((used, ms)) = times(words.get(at..).unwrap_or_default()) {
                    parsed.estimate = parsed.estimate.or(Some(ms));
                    at += used;
                    continue;
                }
                title.push(*word);
            }
        }
        at += 1;
    }
    parsed.title = title.join(" ");
    parsed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(input: &str) -> Parsed {
        let projects = [json!({"id": "p1", "title": "Shopping List"}), json!({"id": "p2", "title": "Shopping"}), json!({"id": "p3", "title": "Дом"})];
        let tags = [json!({"id": "t1", "title": "Groceries"})];
        // A Wednesday.
        parse(input, &projects, &tags, NaiveDate::from_ymd_opt(2026, 12, 23).unwrap())
    }

    #[test]
    fn a_whole_line() {
        let parsed = read("Buy milk +shop #groceries #New @tomorrow 1h 30m");
        assert_eq!(parsed.title, "Buy milk");
        assert_eq!(parsed.project, Some(("p2".into(), "Shopping".into())));
        assert_eq!((parsed.tags, parsed.new_tags), (vec![("t1".into(), "Groceries".into())], vec!["New".into()]));
        assert_eq!((parsed.due.unwrap().to_string(), parsed.estimate), ("2026-12-24".into(), Some(5_400_000.0)));
        assert!(parsed.unknown.is_empty());
    }

    #[test]
    fn words_that_only_look_like_signs() {
        assert_eq!(read("#1 priority: fix 5 bugs + tests").title, "#1 priority: fix 5 bugs + tests");
        assert_eq!(read("Plan 3 months, 5 minutes, h, 1.h").title, "Plan 3 months, 5 minutes, h, 1.h");
        let parsed = read("Call +zz +unknown @home #a #A 🙂");
        assert_eq!((parsed.title.as_str(), parsed.new_tags.len()), ("Call 🙂", 1));
        assert_eq!(parsed.unknown, ["+zz", "+unknown", "@home"]);
        assert_eq!(read(""), Parsed::default());
        assert_eq!(read("x +дом").project.unwrap().0, "p3");
    }

    #[test]
    fn days() {
        let day = |raw: &str| read(&format!("x @{raw}")).due.map(|day| day.to_string());
        for (raw, wanted) in [("today", "2026-12-23"), ("WED", "2026-12-30"), ("thu", "2026-12-24"), ("tue", "2026-12-29"), ("2027-02-28", "2027-02-28"), ("1-5", "2026-01-05"), ("12-31", "2026-12-31")] {
            assert_eq!(day(raw).as_deref(), Some(wanted), "{raw}");
        }
        for bad in ["2027-02-29", "13-1", "2-30", "someday", "99999999-1", "-"] {
            assert_eq!(day(bad), None, "{bad}");
        }
        assert_eq!(read("x !fri @mon").due.unwrap().to_string(), "2026-12-25");
    }

    #[test]
    fn estimates() {
        for (raw, minutes) in [("30m", 30.0), ("1.5h", 90.0), ("1H15M", 75.0), ("2 h", 120.0), ("1h 5 m", 65.0)] {
            let parsed = read(&format!("x {raw}"));
            assert_eq!((parsed.title.as_str(), parsed.estimate), ("x", Some(minutes * 60_000.0)), "{raw}");
        }
        for bad in ["0m", "h", "1.2.3h", "30min", "m30"] {
            assert_eq!(read(&format!("x {bad}")).estimate, None, "{bad}");
        }
        assert_eq!(read("30m x 10m").estimate, Some(1_800_000.0));
        assert_eq!(whole(1.4), json!(1));
    }
}
