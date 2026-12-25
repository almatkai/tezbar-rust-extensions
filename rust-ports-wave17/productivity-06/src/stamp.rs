//! Dates in the notation of the JavaScript libraries the originals use: `YYYY-MM-DD [at] HH:mm`,
//! `MMMM Do, YYYY`. From the accepted lane `productivity-04`, with ordinal days added.
use chrono::{DateTime, Datelike, FixedOffset, NaiveDate};

/// "1st", "22nd", "13th"
pub fn ordinal(day: u32) -> String {
    let ending = match (day % 10, day % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{day}{ending}")
}

/// The title of a daily note in Roam: "August 1st, 2023".
pub fn daily_title(day: NaiveDate) -> String {
    format!("{} {}, {}", day.format("%B"), ordinal(day.day()), day.year())
}

pub fn stamp(format: &str, time: DateTime<FixedOffset>) -> String {
    let (mut out, mut rest) = (String::new(), format);
    while let Some(first) = rest.chars().next() {
        if let Some((literal, after)) = rest.strip_prefix('[').and_then(|inner| inner.split_once(']')).filter(|(literal, _)| !literal.is_empty()) {
            out.push_str(literal);
            rest = after;
            continue;
        }
        if let Some(after) = rest.strip_prefix("Do") {
            out.push_str(&ordinal(time.day()));
            rest = after;
            continue;
        }
        let run = rest.chars().take_while(|c| *c == first).count();
        let longest = match first {
            'Y' | 'M' | 'd' => 4,
            'S' => 3,
            'D' | 'H' | 'h' | 'm' | 's' | 'Z' => 2,
            _ => 1,
        };
        let length = run.min(longest);
        let pattern = match (first, length) {
            ('Y', 4) => "%Y",
            ('Y', 2) => "%y",
            ('M', 1) => "%-m",
            ('M', 2) => "%m",
            ('M', 3) => "%b",
            ('M', 4) => "%B",
            ('D', 1) => "%-d",
            ('D', 2) => "%d",
            ('d', 1) => "%w",
            ('d', 2 | 3) => "%a",
            ('d', 4) => "%A",
            ('H', 1) => "%-H",
            ('H', 2) => "%H",
            ('h', 1) => "%-I",
            ('h', 2) => "%I",
            ('m', 1) => "%-M",
            ('m', 2) => "%M",
            ('s', 1) => "%-S",
            ('s', 2) => "%S",
            ('S', 3) => "%3f",
            ('Z', 1) => "%:z",
            ('Z', 2) => "%z",
            ('A', _) => "%p",
            ('a', _) => "%P",
            _ => "",
        };
        // The letters are ASCII, so `length` is also a length in bytes for them.
        let size = if pattern.is_empty() { first.len_utf8() } else { length };
        if pattern.is_empty() {
            out.push(first);
        } else {
            let text = time.format(pattern).to_string();
            out.push_str(if (first, length) == ('d', 2) { text.get(..2).unwrap_or(&text) } else { &text });
        }
        rest = &rest[size..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_follow_the_format() {
        let time = DateTime::parse_from_rfc3339("2026-03-04T05:06:07.089+05:00").unwrap();
        for (format, expected) in [
            ("YYYYMMDDHHmmss", "20260304050607"),
            ("D/M/YY H:m:s.SSS", "4/3/26 5:6:7.089"),
            ("dddd, MMMM Do [YYYY] h:mm a A", "Wednesday, March 4th YYYY 5:06 am AM"),
            ("dd ddd d MMM hh Z ZZ", "We Wed 3 Mar 05 +05:00 +0500"),
            ("Заметка 📝 YYYY", "Заметка 📝 2026"),
            ("[open Y S", "[open Y S"),
            ("%Y%%", "%Y%%"),
            ("", ""),
        ] {
            assert_eq!(stamp(format, time), expected, "{format}");
        }
    }

    #[test]
    fn days_are_named_like_in_roam() {
        let named = |day| daily_title(NaiveDate::from_ymd_opt(2023, 8, day).unwrap());
        assert_eq!((named(1), named(2), named(3)), ("August 1st, 2023".into(), "August 2nd, 2023".into(), "August 3rd, 2023".into()));
        assert_eq!((named(11), named(13), named(22), named(30)), ("August 11th, 2023".into(), "August 13th, 2023".into(), "August 22nd, 2023".into(), "August 30th, 2023".into()));
    }
}
