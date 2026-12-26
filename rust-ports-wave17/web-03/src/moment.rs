//! The date patterns of moment.js, in English, for the date format setting of invoices.
use chrono::{DateTime, Datelike, Local, NaiveDate, Timelike};

/// Longer tokens stand before their beginnings.
const TOKENS: [&str; 61] = [
    "YYYYYY", "YYYYY", "YYYY", "YY", "Y", "gggg", "gg", "GGGG", "GG", "MMMM", "MMM", "MM", "Mo", "M", "DDDo", "DDDD", "DDD", "DD", "Do", "D",
    "dddd", "ddd", "dd", "do", "d", "e", "E", "ww", "wo", "w", "WW", "Wo", "W", "Qo", "Q", "HH", "H", "hh", "h", "kk", "k", "mm", "m", "ss",
    "s", "A", "a", "LTS", "LT", "LLLL", "LLL", "LL", "L", "llll", "lll", "ll", "l", "ZZ", "Z", "X", "x",
];

pub fn format(at: &DateTime<Local>, pattern: &str) -> String {
    let mut out = String::new();
    let mut rest = pattern;
    while let Some(c) = rest.chars().next() {
        if c == '[' {
            // Text in brackets, up to the last closing one before the next opening one.
            let inner = rest.get(1..).unwrap_or_default();
            let end = inner.find('[').unwrap_or(inner.len());
            if let Some(close) = inner.get(..end).and_then(|part| part.rfind(']')) {
                out.push_str(inner.get(..close).unwrap_or_default());
                rest = inner.get(close + 1..).unwrap_or_default();
                continue;
            }
        }
        if let Some(tail) = rest.strip_prefix('\\') {
            let token = TOKENS.iter().find(|token| tail.starts_with(**token)).copied().unwrap_or_default();
            out.push_str(token);
            rest = tail.get(token.len()..).unwrap_or_default();
            continue;
        }
        if let Some(fraction) = Some(rest.chars().take_while(|c| *c == 'S').count().min(9)).filter(|n| *n > 0) {
            out.extend(format!("{:09}", at.nanosecond() % 1_000_000_000).chars().take(fraction));
            rest = rest.get(fraction..).unwrap_or_default();
            continue;
        }
        match TOKENS.iter().find(|token| rest.starts_with(**token)) {
            Some(token) => {
                out.push_str(&value(at, token));
                rest = rest.get(token.len()..).unwrap_or_default();
            }
            None => {
                out.push(c);
                rest = rest.get(c.len_utf8()..).unwrap_or_default();
            }
        }
    }
    out
}

fn ordinal(number: u32) -> String {
    let ending = match (number % 10, number % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{number}{ending}")
}

/// Week and year as the United States count them: weeks begin on Sunday, the first one has 1 January.
fn american_week(day: NaiveDate) -> (u32, i32) {
    let to_saturday = u64::from(6 - day.weekday().num_days_from_sunday());
    let saturday = day.checked_add_days(chrono::Days::new(to_saturday)).unwrap_or(day);
    (saturday.ordinal0() / 7 + 1, saturday.year())
}

fn value(at: &DateTime<Local>, token: &str) -> String {
    let (year, month, day, hour) = (at.year(), at.month(), at.day(), at.hour());
    let twelve = if hour % 12 == 0 { 12 } else { hour % 12 };
    let night = if hour == 0 { 24 } else { hour };
    let quarter = (month - 1) / 3 + 1;
    let sunday_based = at.weekday().num_days_from_sunday();
    let (week, week_year) = american_week(at.date_naive());
    let iso = at.iso_week();
    let short = |year: i32| format!("{:02}", year.rem_euclid(100));
    let named = |pattern: &str| at.format(pattern).to_string();
    let whole = |pattern: &str| format(at, pattern);
    match token {
        "YYYYYY" => format!("{year:+07}"),
        "YYYYY" => format!("{year:05}"),
        "YYYY" => format!("{year:04}"),
        "YY" => short(year),
        "Y" => year.to_string(),
        "gggg" => format!("{week_year:04}"),
        "gg" => short(week_year),
        "GGGG" => format!("{:04}", iso.year()),
        "GG" => short(iso.year()),
        "MMMM" => named("%B"),
        "MMM" => named("%b"),
        "MM" => format!("{month:02}"),
        "Mo" => ordinal(month),
        "M" => month.to_string(),
        "DDDo" => ordinal(at.ordinal()),
        "DDDD" => format!("{:03}", at.ordinal()),
        "DDD" => at.ordinal().to_string(),
        "DD" => format!("{day:02}"),
        "Do" => ordinal(day),
        "D" => day.to_string(),
        "dddd" => named("%A"),
        "ddd" => named("%a"),
        "dd" => named("%a").chars().take(2).collect(),
        "do" => ordinal(sunday_based),
        "d" | "e" => sunday_based.to_string(),
        "E" => at.weekday().number_from_monday().to_string(),
        "ww" => format!("{week:02}"),
        "wo" => ordinal(week),
        "w" => week.to_string(),
        "WW" => format!("{:02}", iso.week()),
        "Wo" => ordinal(iso.week()),
        "W" => iso.week().to_string(),
        "Qo" => ordinal(quarter),
        "Q" => quarter.to_string(),
        "HH" => format!("{hour:02}"),
        "H" => hour.to_string(),
        "hh" => format!("{twelve:02}"),
        "h" => twelve.to_string(),
        "kk" => format!("{night:02}"),
        "k" => night.to_string(),
        "mm" => format!("{:02}", at.minute()),
        "m" => at.minute().to_string(),
        "ss" => format!("{:02}", at.second()),
        "s" => at.second().to_string(),
        "A" => named("%p"),
        "a" => named("%P"),
        "LTS" => whole("h:mm:ss A"),
        "LT" => whole("h:mm A"),
        "LLLL" => whole("dddd, MMMM D, YYYY h:mm A"),
        "LLL" => whole("MMMM D, YYYY h:mm A"),
        "LL" => whole("MMMM D, YYYY"),
        "L" => whole("MM/DD/YYYY"),
        "llll" => whole("ddd, MMM D, YYYY h:mm A"),
        "lll" => whole("MMM D, YYYY h:mm A"),
        "ll" => whole("MMM D, YYYY"),
        "l" => whole("M/D/YYYY"),
        "ZZ" => named("%z"),
        "Z" => named("%:z"),
        "X" => at.timestamp().to_string(),
        "x" => at.timestamp_millis().to_string(),
        _ => token.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    /// The expected texts come from moment.js 2.31.0.
    #[test]
    fn formats_like_the_original_library() {
        let at = Local.with_ymd_and_hms(2026, 11, 2, 5, 4, 9).unwrap() + chrono::Duration::milliseconds(70);
        for (pattern, expected) in [
            ("MMMM D, YYYY", "November 2, 2026"),
            ("Do MMM YY", "2nd Nov 26"),
            ("DD/MM/YYYY HH:mm:ss.SSS", "02/11/2026 05:04:09.070"),
            ("dddd ddd dd d do E e", "Monday Mon Mo 1 1st 1 1"),
            ("DDD DDDD DDDo Q Qo", "306 306 306th 4 4th"),
            ("w ww wo W WW Wo gg gggg GG GGGG", "45 45 45th 45 45 45th 26 2026 26 2026"),
            ("h hh H HH k kk A a", "5 05 5 05 5 05 AM am"),
            ("L LL LLL", "11/02/2026 November 2, 2026 November 2, 2026 5:04 AM"),
            ("LLLL LT LTS", "Monday, November 2, 2026 5:04 AM 5:04 AM 5:04:09 AM"),
            ("l ll lll llll", "11/2/2026 Nov 2, 2026 Nov 2, 2026 5:04 AM Mon, Nov 2, 2026 5:04 AM"),
            ("M Mo MM m s S SS Y YYYYY YYYYYY", "11 11th 11 4 9 0 07 2026 02026 +002026"),
        ] {
            assert_eq!(format(&at, pattern), expected, "{pattern}");
        }
        assert_eq!(format(&at, "[Datum] D \\M [x"), format!("Datum 2 M [{}", at.timestamp_millis()));
        assert_eq!(format(&at, "Дата: D 👋 ["), "Дата: 2 👋 [");
    }

    #[test]
    fn weeks_at_the_turn_of_the_year() {
        let week = |year, month, day| american_week(NaiveDate::from_ymd_opt(year, month, day).unwrap());
        assert_eq!([week(2026, 1, 1), week(2025, 12, 28), week(2025, 12, 27), week(2027, 1, 3)], [(1, 2026), (1, 2026), (52, 2025), (2, 2027)]);
    }
}
