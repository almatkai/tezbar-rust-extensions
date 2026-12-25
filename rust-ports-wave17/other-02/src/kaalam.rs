//! The current time in many formats. The format letters are those of Day.js.
use crate::kit::{self, Row, View};
use chrono::{DateTime, Datelike, Local, TimeZone, Timelike};
use serde_json::{json, Value};
use std::fmt::Display;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const SECTIONS: [(&str, &[&str]); 3] = [
    (
        "12-hour formats",
        &["h:mm A", "h:mm:ss A", "MM/DD/YYYY", "MMMM D, YYYY", "MMMM D, YYYY h:mm A", "dddd, MMMM D, YYYY h:mm A", "M/D/YYYY", "MMM D, YYYY", "MMM D, YYYY h:mm A", "ddd, MMM D, YYYY h:mm A"],
    ),
    (
        "24-hour formats",
        &["H:mm", "H:mm:ss", "MM/DD/YYYY", "MMMM D, YYYY", "MMMM D, YYYY H:mm", "dddd, MMMM D, YYYY H:mm", "M/D/YYYY", "MMM D, YYYY", "MMM D, YYYY H:mm", "ddd, MMM D, YYYY H:mm"],
    ),
    ("ISO 8601", &["YYYY-MM-DD", "YYYY-MM-DDTHH:mm:ss", "YYYY-MM-DDTHH:mm:ssZ", "YYYYMMDDTHHmmss[Z]"]),
];

/// The letters that belong together, longest first.
const TOKENS: [&str; 22] = ["YYYY", "YY", "MMMM", "MMM", "MM", "M", "DD", "D", "dddd", "ddd", "dd", "d", "HH", "H", "hh", "h", "mm", "m", "SSS", "ss", "s", "ZZ"];

fn format<Z: TimeZone>(time: &DateTime<Z>, pattern: &str) -> String
where
    Z::Offset: Display,
{
    let mut out = String::new();
    let mut rest = pattern;
    while let Some(first) = rest.chars().next() {
        // Text in brackets stays as it is.
        if let Some((literal, after)) = rest.strip_prefix('[').and_then(|r| r.split_once(']')).filter(|(literal, _)| !literal.is_empty()) {
            out.push_str(literal);
            rest = after;
            continue;
        }
        let single = &rest[..first.len_utf8()];
        let token = TOKENS.into_iter().find(|token| rest.starts_with(token)).unwrap_or(single);
        rest = &rest[token.len()..];
        let names = |name: &str| time.format(name).to_string();
        let half = (time.hour() + 11) % 12 + 1;
        out.push_str(&match token {
            "YYYY" => format!("{:04}", time.year()),
            "YY" => format!("{:02}", time.year().rem_euclid(100)),
            "MMMM" => names("%B"),
            "MMM" => names("%b"),
            "MM" => format!("{:02}", time.month()),
            "M" => time.month().to_string(),
            "DD" => format!("{:02}", time.day()),
            "D" => time.day().to_string(),
            "dddd" => names("%A"),
            "ddd" => names("%a"),
            "dd" => names("%a").chars().take(2).collect(),
            "d" => time.weekday().num_days_from_sunday().to_string(),
            "HH" => format!("{:02}", time.hour()),
            "H" => time.hour().to_string(),
            "hh" => format!("{half:02}"),
            "h" => half.to_string(),
            "mm" => format!("{:02}", time.minute()),
            "m" => time.minute().to_string(),
            "ss" => format!("{:02}", time.second()),
            "s" => time.second().to_string(),
            "SSS" => format!("{:03}", time.timestamp_subsec_millis().min(999)),
            "A" => names("%p"),
            "a" => names("%P"),
            "Z" => names("%:z"),
            "ZZ" => names("%z"),
            other => other.to_owned(),
        });
    }
    out
}

fn row(view: &mut View, id: &str, shown: &str, pattern: &str) -> Value {
    let actions = vec![kit::copy(view, "Copy to Clipboard", shown, "Copied")];
    Row { id, title: shown, subtitle: pattern, icon: kit::icon("clock", "blue"), actions, ..Row::default() }.build()
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match (command, op) {
        ("now", "extension:run-command") => {
            let pattern = Some(kit::text(&payload["preferences"], "nowTimeFormat")).filter(|p| !p.is_empty()).unwrap_or("YYYY-MM-DD");
            let shown = format(&Local::now(), pattern);
            kit::paste(ctx, &shown).await?;
            Ok(sdk::no_view(&format!("Pasted {}", ui::clean_line(&shown, 200))))
        }
        ("index", "extension:run-command") => {
            let now = Local::now();
            let mut view = View::default();
            let mut children = vec![];
            for (index, (title, patterns)) in SECTIONS.into_iter().enumerate() {
                let rows = patterns.iter().enumerate().map(|(n, pattern)| row(&mut view, &format!("{index}-{n}"), &format(&now, pattern), pattern)).collect();
                children.extend(kit::section(title, "", rows));
            }
            let unix = row(&mut view, "unix", &now.timestamp_millis().to_string(), "Unix timestamp");
            children.extend(kit::section("Unix timestamp", "", vec![unix]));
            Ok(view.finish(state, "Show Time", kit::list(children, json!({"searchBarPlaceholder": "Filter by title"}))))
        }
        ("index", "extension:invoke-action") => match ui::route(state, payload) {
            Some((verb, data)) if verb == "copy" => ui::copy_text(ctx, kit::text(&data, "text"), "Copied").await,
            _ => Ok(sdk::unchanged()),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;

    fn at(hour: u32, pattern: &str) -> String {
        let zone = FixedOffset::west_opt(3 * 3600 + 1800).unwrap();
        let time = zone.with_ymd_and_hms(2024, 2, 4, hour, 5, 6).unwrap() + chrono::Duration::milliseconds(7);
        format(&time, pattern)
    }

    #[test]
    fn every_letter() {
        assert_eq!(at(15, "YYYY YY M MM MMM MMMM D DD d dd ddd dddd"), "2024 24 2 02 Feb February 4 04 0 Su Sun Sunday");
        assert_eq!(at(15, "H HH h hh m mm s ss SSS A a Z ZZ"), "15 15 3 03 5 05 6 06 007 PM pm -03:30 -0330");
        assert_eq!((at(0, "h A"), at(12, "h A"), at(23, "h A")), ("12 AM".into(), "12 PM".into(), "11 PM".into()));
    }

    #[test]
    fn everything_else_is_kept() {
        assert_eq!(at(9, "YYYY-MM-DDTHH:mm:ssZ"), "2024-02-04T09:05:06-03:30");
        assert_eq!(at(9, "YYYYMMDDTHHmmss[Z]"), "20240204T090506Z");
        assert_eq!(at(9, "[Today is] D 👋 [] [open"), "Today is 4 👋 [] [open");
        assert_eq!(at(9, "год"), "год");
        assert_eq!(at(9, ""), "");
    }
}
