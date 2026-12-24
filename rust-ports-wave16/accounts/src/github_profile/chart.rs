//! Drawings: the contribution calendar and bar charts. They read well on light and dark backgrounds.
use super::Day;
use crate::kit;
use chrono::{Datelike, NaiveDate};

const GREENS: [&str; 4] = ["#9be9a8", "#40c463", "#30a14e", "#216e39"];
const TEXT: &str = "#8b949e";

fn label(x: f64, y: f64, anchor: &str, words: &str) -> String {
    let safe = words.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    format!("<text x=\"{x:.0}\" y=\"{y:.0}\" text-anchor=\"{anchor}\" font-family=\"sans-serif\" font-size=\"11\" fill=\"{TEXT}\">{safe}</text>")
}

fn wrap(width: f64, height: f64, body: &str) -> String {
    kit::svg(&format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width:.0}\" height=\"{height:.0}\" viewBox=\"0 0 {width:.0} {height:.0}\">{body}</svg>"))
}

/// One column per week, Sunday on top, darker for more contributions.
pub fn calendar(days: &[Day]) -> String {
    let Some(first) = days.first() else { return String::new() };
    let sunday = first.date - chrono::Days::new(first.date.weekday().num_days_from_sunday().into());
    let mut body = String::new();
    let mut month = 0;
    for day in days {
        let place = (day.date - sunday).num_days();
        let (week, row) = ((place / 7) as f64, (place % 7) as f64);
        let (x, y) = (30.0 + week * 13.0, 20.0 + row * 13.0);
        let style = match day.level {
            0 => "fill=\"#8b949e\" fill-opacity=\"0.2\"".to_owned(),
            level => format!("fill=\"{}\"", GREENS[usize::from(level.min(4)) - 1]),
        };
        body.push_str(&format!("<rect x=\"{x:.0}\" y=\"{y:.0}\" width=\"10\" height=\"10\" rx=\"2\" {style}/>"));
        // A month is named above its first full week.
        if row == 0.0 && day.date.month() != month {
            if day.date.day() <= 7 {
                body.push_str(&label(x, 13.0, "start", &day.date.format("%b").to_string()));
            }
            month = day.date.month();
        }
    }
    for (row, name) in [(1.0, "Mon"), (3.0, "Wed"), (5.0, "Fri")] {
        body.push_str(&label(26.0, 29.0 + row * 13.0, "end", name));
    }
    let weeks = days.last().map_or(0, |last: &Day| (last.date - sunday).num_days() / 7 + 1) as f64;
    wrap(34.0 + weeks * 13.0, 114.0, &body)
}

/// Upright bars with their number above and their name below.
pub fn columns(bars: &[(String, u64)]) -> String {
    let most = bars.iter().map(|(_, count)| *count).max().unwrap_or_default().max(1) as f64;
    let step = 640.0 / bars.len().max(1) as f64;
    let mut body = String::new();
    for (index, (name, count)) in bars.iter().enumerate() {
        let height = *count as f64 / most * 130.0;
        let (x, middle) = (index as f64 * step + step * 0.15, (index as f64 + 0.5) * step);
        body.push_str(&format!("<rect x=\"{x:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{height:.1}\" rx=\"3\" fill=\"#40c463\"/>", 150.0 - height, step * 0.7));
        body.push_str(&label(middle, 145.0 - height, "middle", &count.to_string()));
        body.push_str(&label(middle, 166.0, "middle", name));
    }
    wrap(640.0, 172.0, &body)
}

/// Lying bars, one line each, in the given colors.
pub fn lines(bars: &[(String, u64, String)]) -> String {
    let most = bars.iter().map(|(_, count, _)| *count).max().unwrap_or_default().max(1) as f64;
    let mut body = String::new();
    for (index, (name, count, color)) in bars.iter().enumerate() {
        let y = index as f64 * 24.0;
        let width = *count as f64 / most * 420.0;
        body.push_str(&label(130.0, y + 15.0, "end", name));
        body.push_str(&format!("<rect x=\"140\" y=\"{:.0}\" width=\"{width:.1}\" height=\"14\" rx=\"3\" fill=\"{color}\"/>", y + 4.0));
        body.push_str(&label(148.0 + width, y + 15.0, "start", &count.to_string()));
    }
    wrap(640.0, bars.len() as f64 * 24.0 + 4.0, &body)
}

/// Contributions of the last twelve months, one bar each.
pub fn months(days: &[Day]) -> Vec<(String, u64)> {
    let mut found: Vec<(NaiveDate, u64)> = vec![];
    for day in days {
        let Some(month) = day.date.with_day(1) else { continue };
        match found.last_mut().filter(|(known, _)| *known == month) {
            Some((_, count)) => *count += day.count,
            None => found.push((month, day.count)),
        }
    }
    // The calendar covers a year and some days, so the first month is there twice.
    let extra = found.len().saturating_sub(12);
    found.into_iter().skip(extra).map(|(month, count)| (month.format("%b").to_string(), count)).collect()
}

/// Contributions by day of the week, from Monday.
pub fn weekdays(days: &[Day]) -> Vec<(String, u64)> {
    let mut found: Vec<(String, u64)> = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"].map(|name| (name.to_owned(), 0)).into();
    for day in days {
        found[day.date.weekday().num_days_from_monday() as usize].1 += day.count;
    }
    found
}
