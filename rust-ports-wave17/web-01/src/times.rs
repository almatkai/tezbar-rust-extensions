//! How long ago something was, in words.
use chrono::Utc;

fn since(seconds: f64) -> String {
    if !seconds.is_finite() {
        return String::new();
    }
    let seconds = seconds.abs();
    let (minutes, hours, days) = (seconds / 60.0, seconds / 3600.0, seconds / 86_400.0);
    let some = |count: f64, one: &str, many: &str| if count.round() <= 1.0 { one.to_owned() } else { format!("{count:.0} {many} ago") };
    if seconds < 45.0 {
        "just now".into()
    } else if minutes < 45.0 {
        some(minutes, "a minute ago", "minutes")
    } else if hours < 22.0 {
        some(hours, "an hour ago", "hours")
    } else if days < 26.0 {
        some(days, "a day ago", "days")
    } else if days < 320.0 {
        some(days / 30.4, "a month ago", "months")
    } else {
        some(days / 365.25, "a year ago", "years")
    }
}

/// `time` in seconds since 1970. The clocks of two computers may differ, so a time that is
/// still to come counts as now.
pub fn ago(time: f64) -> String {
    let now = Utc::now().timestamp_millis() as f64 / 1000.0;
    since((now - time).max(0.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_become_words() {
        let day = 86_400.0;
        let cases = [(0.0, "just now"), (60.0, "a minute ago"), (300.0, "5 minutes ago"), (3000.0, "an hour ago"), (7200.0, "2 hours ago")];
        for (seconds, words) in cases.into_iter().chain([(day, "a day ago"), (9.0 * day, "9 days ago"), (30.0 * day, "a month ago")]) {
            assert_eq!(since(seconds), words, "{seconds}");
        }
        assert_eq!((since(800.0 * day), since(f64::NAN), ago(f64::MAX)), ("2 years ago".into(), String::new(), "just now".into()));
    }
}
