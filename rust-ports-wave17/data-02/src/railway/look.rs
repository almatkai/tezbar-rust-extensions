//! How states, amounts and charts look.
use base64::{engine::general_purpose::STANDARD, Engine};
use std::fmt::Write;

/// Label, color, icon, and a character for the menu bar.
pub fn status(raw: &str) -> (String, &'static str, &'static str, char) {
    let (label, color, icon, sign) = match raw {
        "SUCCESS" => ("Active", "green", "check-circle", '✓'),
        "BUILDING" => ("Building", "blue", "progress", '◐'),
        "DEPLOYING" => ("Deploying", "blue", "progress", '◐'),
        "INITIALIZING" => ("Initializing", "blue", "progress", '◐'),
        "QUEUED" => ("Queued", "secondary-text", "clock", '…'),
        "WAITING" => ("Waiting", "secondary-text", "clock", '…'),
        "NEEDS_APPROVAL" => ("Needs Approval", "yellow", "question", '?'),
        "FAILED" => ("Failed", "red", "xmark", '✗'),
        "CRASHED" => ("Crashed", "red", "exclamationmark", '!'),
        "SLEEPING" => ("Sleeping", "purple", "moon", '☾'),
        "REMOVING" => ("Removing", "secondary-text", "progress", '◐'),
        "REMOVED" => ("Removed", "secondary-text", "minus", '−'),
        "SKIPPED" => ("Skipped", "secondary-text", "arrowright", '→'),
        other => return (crate::kit::title_case(other), "secondary-text", "circle", '○'),
    };
    (label.into(), color, icon, sign)
}

pub fn in_progress(status: &str) -> bool {
    matches!(status, "BUILDING" | "DEPLOYING" | "INITIALIZING" | "QUEUED" | "WAITING" | "REMOVING")
}

/// There is still something that can be restarted or removed.
pub fn is_running(status: &str) -> bool {
    matches!(status, "SUCCESS" | "CRASHED" | "SLEEPING")
}

/// While something is built or after it failed, the build log has the answer.
pub fn log_type(status: &str) -> &'static str {
    if matches!(status, "BUILDING" | "QUEUED" | "INITIALIZING" | "WAITING" | "FAILED") { "build" } else { "deploy" }
}

pub fn usd(value: f64) -> String {
    let (whole, cents) = format!("{:.2}", value.abs()).split_once('.').map(|(a, b)| (a.to_owned(), b.to_owned())).unwrap_or_default();
    format!("{}${}.{cents}", if value < -0.004 { "-" } else { "" }, grouped(&whole))
}

/// Digits in groups of three.
pub fn grouped(digits: &str) -> String {
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

pub fn percent(value: f64) -> String {
    format!("{value:.0}%")
}

pub fn cpu(value: f64) -> String {
    match value {
        _ if value <= 0.0 => "0 vCPU".into(),
        _ if value < 0.01 => "< 0.01 vCPU".into(),
        _ if value < 1.0 => format!("{value:.2} vCPU"),
        _ => format!("{value:.1} vCPU"),
    }
}

pub fn gigabytes(value: f64) -> String {
    let megabytes = value * 1024.0;
    match value {
        _ if value <= 0.0 => "0 MB".into(),
        _ if value < 0.001 => format!("{megabytes:.2} MB"),
        _ if value < 1.0 && megabytes < 10.0 => format!("{megabytes:.1} MB"),
        _ if value < 1.0 => format!("{megabytes:.0} MB"),
        _ if value < 10.0 => format!("{value:.2} GB"),
        _ => format!("{value:.1} GB"),
    }
}

/// How full something is.
pub fn load_color(percent: f64) -> &'static str {
    match percent {
        _ if percent > 85.0 => "red",
        _ if percent >= 60.0 => "yellow",
        _ => "green",
    }
}

/// An area chart. `points` are times and values in order of time.
pub fn chart(points: &[(f64, f64)], color: &str, format: fn(f64) -> String, limit: Option<f64>) -> String {
    const WIDTH: f64 = 640.0;
    const HEIGHT: f64 = 180.0;
    const EDGE: f64 = 6.0;
    let (Some(first), Some(last)) = (points.first(), points.last()) else { return String::new() };
    if points.len() < 2 {
        return String::new();
    }
    let span = (last.0 - first.0).max(1.0);
    // The scale follows the use. With the limit as the top, most services would be a flat line.
    let top = points.iter().map(|(_, value)| *value).fold(0.0, f64::max) * 1.2;
    let top = if top > 0.0 { top } else { 1.0 };
    let x = |time: f64| EDGE + (time - first.0) / span * (WIDTH - EDGE * 2.0);
    let y = |value: f64| HEIGHT - EDGE - value.max(0.0) / top * (HEIGHT - EDGE * 2.0);
    let mut line = String::new();
    for (index, (time, value)) in points.iter().enumerate() {
        let _ = write!(line, "{}{:.1},{:.1} ", if index == 0 { 'M' } else { 'L' }, x(*time), y(*value));
    }
    let bottom = HEIGHT - EDGE;
    let area = format!("{line}L{:.1},{bottom} L{:.1},{bottom} Z", x(last.0), x(first.0));
    let limit = limit.filter(|limit| *limit > 0.0 && *limit <= top).map(|limit| {
        let at = y(limit);
        format!("<line x1=\"{EDGE}\" x2=\"{}\" y1=\"{at:.1}\" y2=\"{at:.1}\" stroke=\"#9CA3AF\" stroke-width=\"1.5\" stroke-dasharray=\"6 4\"/>", WIDTH - EDGE)
    });
    let label = "font-family=\"Helvetica, Arial, sans-serif\" font-size=\"12\" fill=\"#9CA3AF\"";
    let highest = format(top).replace('<', "&lt;");
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{WIDTH}\" height=\"{HEIGHT}\" viewBox=\"0 0 {WIDTH} {HEIGHT}\">{}<path d=\"{area}\" fill=\"{color}\" fill-opacity=\"0.18\"/>\
         <path d=\"{line}\" fill=\"none\" stroke=\"{color}\" stroke-width=\"2.5\" stroke-linejoin=\"round\"/><text x=\"10\" y=\"18\" {label}>{highest}</text><text x=\"10\" y=\"170\" {label}>0</text></svg>",
        limit.unwrap_or_default()
    );
    format!("![Chart](data:image/svg+xml;base64,{})", STANDARD.encode(svg))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts_are_readable() {
        assert_eq!([usd(0.0), usd(1234567.891), usd(-5.5), usd(-0.001)], ["$0.00", "$1,234,567.89", "-$5.50", "$0.00"]);
        assert_eq!([cpu(0.0), cpu(0.001), cpu(0.256), cpu(2.0)], ["0 vCPU", "< 0.01 vCPU", "0.26 vCPU", "2.0 vCPU"]);
        assert_eq!([gigabytes(0.0), gigabytes(0.0005), gigabytes(0.005), gigabytes(0.5), gigabytes(1.5), gigabytes(12.34)], ["0 MB", "0.51 MB", "5.1 MB", "512 MB", "1.50 GB", "12.3 GB"]);
        assert_eq!((percent(33.4), load_color(86.0), load_color(60.0), load_color(5.0)), ("33%".into(), "red", "yellow", "green"));
    }

    #[test]
    fn states() {
        assert_eq!((status("SUCCESS").0, status("NEW_STATE").0), ("Active".into(), "New State".into()));
        assert!(in_progress("REMOVING") && !in_progress("SUCCESS") && is_running("CRASHED") && !is_running("FAILED"));
        assert_eq!((log_type("FAILED"), log_type("SUCCESS")), ("build", "deploy"));
    }

    #[test]
    fn charts() {
        assert_eq!((chart(&[], "#fff", cpu, None), chart(&[(1.0, 1.0)], "#fff", cpu, None)), (String::new(), String::new()));
        let drawn = chart(&[(1.0, 0.0), (2.0, 0.005)], "#fff", cpu, Some(0.005));
        let svg = String::from_utf8(STANDARD.decode(drawn.trim_start_matches("![Chart](data:image/svg+xml;base64,").trim_end_matches(')')).unwrap()).unwrap();
        assert!(svg.contains("&lt; 0.01 vCPU") && svg.contains("<line") && !svg.contains("NaN"), "{svg}");
        assert!(chart(&[(1.0, 0.0), (1.0, 0.0)], "#fff", gigabytes, Some(9.0)).len() > 100);
    }
}
