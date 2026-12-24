use crate::model::{resolve_local, MAX_REMINDER_AHEAD_MS, MAX_TOPIC_BYTES};
use chrono::{DateTime, Datelike, Days, Duration as ChronoDuration, Local, Months, NaiveDate, NaiveTime, Weekday};

fn parse_time_token(token: &str) -> Option<NaiveTime> {
    let s = token
        .trim()
        .trim_end_matches([',', '.', '!', '?'])
        .to_ascii_lowercase();
    let (core, ampm) = if let Some(rest) = s.strip_suffix("am") {
        (rest.trim(), Some(false))
    } else if let Some(rest) = s.strip_suffix("pm") {
        (rest.trim(), Some(true))
    } else {
        (s.as_str(), None)
    };
    let (h_str, m_str) = if let Some((h, m)) = core.split_once(':') {
        (h.trim(), m.trim())
    } else if ampm.is_some() {
        (core, "0")
    } else {
        return None;
    };
    let mut h: u32 = h_str.parse().ok()?;
    let m: u32 = m_str.parse().ok()?;
    if m >= 60 {
        return None;
    }
    match ampm {
        Some(false) => {
            if h == 0 || h > 12 {
                return None;
            }
            if h == 12 {
                h = 0;
            }
        }
        Some(true) => {
            if h == 0 || h > 12 {
                return None;
            }
            if h < 12 {
                h += 12;
            }
        }
        None => {
            if h >= 24 {
                return None;
            }
        }
    }
    NaiveTime::from_hms_opt(h, m, 0)
}

fn parse_weekday(word: &str) -> Option<Weekday> {
    match word
        .trim_end_matches([',', '.', '!', '?'])
        .to_ascii_lowercase()
        .as_str()
    {
        "monday" | "mon" => Some(Weekday::Mon),
        "tuesday" | "tue" | "tues" => Some(Weekday::Tue),
        "wednesday" | "wed" => Some(Weekday::Wed),
        "thursday" | "thu" | "thur" | "thurs" => Some(Weekday::Thu),
        "friday" | "fri" => Some(Weekday::Fri),
        "saturday" | "sat" => Some(Weekday::Sat),
        "sunday" | "sun" => Some(Weekday::Sun),
        _ => None,
    }
}

fn clean_topic(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    for prefix in ["remind me to ", "remind me "] {
        if s.to_ascii_lowercase().starts_with(prefix) {
            s = s[prefix.len()..].trim().to_string();
            break;
        }
    }
    let words: Vec<&str> = s.split_whitespace().collect();
    let mut start = 0usize;
    let mut end = words.len();
    while start < end && matches!(words[start].to_ascii_lowercase().as_str(), "to" | "about") {
        start += 1;
    }
    while end > start
        && matches!(
            words[end - 1].to_ascii_lowercase().as_str(),
            "at" | "on" | "in" | "by"
        )
    {
        end -= 1;
    }
    words[start..end].join(" ")
}

fn validate_scheduled_target(
    topic: String,
    target: DateTime<Local>,
    now: DateTime<Local>,
) -> Result<(String, i64), String> {
    if topic.is_empty() {
        return Err("Specify what you want to be reminded about".into());
    }
    if topic.len() > MAX_TOPIC_BYTES {
        return Err("Reminder topic must be at most 4096 bytes".into());
    }
    let now_ms = now.timestamp_millis();
    let target_ms = target.timestamp_millis();
    if target_ms <= now_ms {
        return Err("The requested date is in the past!".into());
    }
    let delta = target_ms
        .checked_sub(now_ms)
        .ok_or_else(|| "Reminder date exceeds maximum supported timer limit".to_string())?;
    if delta > MAX_REMINDER_AHEAD_MS {
        return Err("Reminder date exceeds maximum supported timer limit".into());
    }
    Ok((topic, target_ms))
}

fn parse_relative_duration(now: DateTime<Local>, count_token: &str, unit_token: &str) -> Option<Result<DateTime<Local>, String>> {
    let unit = unit_token.trim_end_matches([',', '.', '!', '?']);
    let is_unit = matches!(
        unit,
        "s" | "sec"
            | "secs"
            | "second"
            | "seconds"
            | "m"
            | "min"
            | "mins"
            | "minute"
            | "minutes"
            | "h"
            | "hr"
            | "hrs"
            | "hour"
            | "hours"
            | "d"
            | "day"
            | "days"
            | "w"
            | "wk"
            | "wks"
            | "week"
            | "weeks"
            | "month"
            | "months"
            | "year"
            | "years"
            | "yr"
            | "yrs"
    );
    if !is_unit {
        return None;
    }
    let amount: i128 = if matches!(count_token, "a" | "an") {
        1
    } else if let Ok(v) = count_token.parse::<i128>() {
        v
    } else {
        return None;
    };
    if amount <= 0 {
        return Some(Err("Reminder time offset must be greater than zero".into()));
    }
    let Ok(n) = i64::try_from(amount) else {
        return Some(Err("Reminder date exceeds maximum supported timer limit".into()));
    };
    let target = match unit {
        "s" | "sec" | "secs" | "second" | "seconds" => {
            ChronoDuration::try_seconds(n).and_then(|d| now.checked_add_signed(d))
        }
        "m" | "min" | "mins" | "minute" | "minutes" => {
            ChronoDuration::try_minutes(n).and_then(|d| now.checked_add_signed(d))
        }
        "h" | "hr" | "hrs" | "hour" | "hours" => {
            ChronoDuration::try_hours(n).and_then(|d| now.checked_add_signed(d))
        }
        "d" | "day" | "days" => {
            ChronoDuration::try_days(n).and_then(|d| now.checked_add_signed(d))
        }
        "w" | "wk" | "wks" | "week" | "weeks" => {
            ChronoDuration::try_weeks(n).and_then(|d| now.checked_add_signed(d))
        }
        "month" | "months" => u32::try_from(n)
            .ok()
            .and_then(|m| now.checked_add_months(Months::new(m))),
        "year" | "years" | "yr" | "yrs" => u32::try_from(n)
            .ok()
            .and_then(|y| y.checked_mul(12))
            .and_then(|m| now.checked_add_months(Months::new(m))),
        _ => None,
    };
    Some(target.ok_or_else(|| "Reminder date exceeds maximum supported timer limit".to_string()))
}

/// Parses plain-English reminders like `"remind me to call Jane tomorrow at 1pm"`
/// or `"stretch in 20 minutes"` relative to `now` using checked calendar math.
pub fn parse_reminder_input(input: &str, now: DateTime<Local>) -> Result<(String, i64), String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("Oops. Did you specify a time you would like to be notified?".into());
    }
    if trimmed.len() > MAX_TOPIC_BYTES + 256 {
        return Err("Reminder input is too long".into());
    }
    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    let lower: Vec<String> = tokens.iter().map(|t| t.to_ascii_lowercase()).collect();

    // 1. Relative: "in <num> <unit>" or "in a/an <unit>" or "in half an hour"
    for i in 0..lower.len() {
        if lower[i] == "in" && i + 2 < lower.len() {
            if i + 3 < lower.len()
                && lower[i + 1] == "half"
                && lower[i + 2] == "an"
                && matches!(
                    lower[i + 3].trim_end_matches([',', '.', '!', '?']),
                    "hour" | "hr"
                )
            {
                let dt = now
                    .checked_add_signed(ChronoDuration::minutes(30))
                    .ok_or_else(|| "Reminder date exceeds maximum supported timer limit".to_string())?;
                let topic = clean_topic(&format!(
                    "{} {}",
                    tokens[..i].join(" "),
                    tokens[i + 4..].join(" ")
                ));
                return validate_scheduled_target(topic, dt, now);
            }
            if let Some(res) = parse_relative_duration(now, &lower[i + 1], &lower[i + 2]) {
                let dt = res?;
                let topic = clean_topic(&format!(
                    "{} {}",
                    tokens[..i].join(" "),
                    tokens[i + 3..].join(" ")
                ));
                return validate_scheduled_target(topic, dt, now);
            }
        }
    }

    // Helper: parse optional "at <time>" or "<time>" starting at index j
    let try_time_at = |j: usize| -> Option<(NaiveTime, usize)> {
        if j < lower.len() && lower[j] == "at" && j + 1 < lower.len() {
            if j + 2 < lower.len()
                && matches!(
                    lower[j + 2].trim_end_matches([',', '.', '!', '?']),
                    "am" | "pm"
                )
            {
                let combined = format!(
                    "{}{}",
                    lower[j + 1],
                    lower[j + 2].trim_end_matches([',', '.', '!', '?'])
                );
                if let Some(t) = parse_time_token(&combined) {
                    return Some((t, 3));
                }
            }
            if let Some(t) = parse_time_token(&lower[j + 1]) {
                return Some((t, 2));
            }
        } else if j < lower.len() {
            if j + 1 < lower.len()
                && matches!(
                    lower[j + 1].trim_end_matches([',', '.', '!', '?']),
                    "am" | "pm"
                )
            {
                let combined = format!(
                    "{}{}",
                    lower[j],
                    lower[j + 1].trim_end_matches([',', '.', '!', '?'])
                );
                if let Some(t) = parse_time_token(&combined) {
                    return Some((t, 2));
                }
            }
            if let Some(t) = parse_time_token(&lower[j]) {
                return Some((t, 1));
            }
        }
        None
    };

    // 2. Explicit ISO date YYYY-MM-DD [at <time>]
    for i in 0..lower.len() {
        let date_tok = tokens[i].trim_end_matches([',', '.', '!', '?']);
        if let Ok(date) = NaiveDate::parse_from_str(date_tok, "%Y-%m-%d") {
            let (time, used) = try_time_at(i + 1).unwrap_or((
                NaiveTime::from_hms_opt(9, 0, 0).unwrap(),
                0,
            ));
            let dt = resolve_local(date, time).ok_or("Invalid local date")?;
            let prefix_end = if i > 0 && lower[i - 1] == "on" { i - 1 } else { i };
            let topic = clean_topic(&format!(
                "{} {}",
                tokens[..prefix_end].join(" "),
                tokens[i + 1 + used..].join(" ")
            ));
            return validate_scheduled_target(topic, dt, now);
        }
    }

    // 3. today / tomorrow / tonight / this evening / [on|next|this] <weekday>
    for i in 0..lower.len() {
        let word = lower[i].trim_end_matches([',', '.', '!', '?']);
        let (date, base_len, default_time) = if word == "today" {
            (now.date_naive(), 1usize, NaiveTime::from_hms_opt(9, 0, 0).unwrap())
        } else if word == "tomorrow" {
            let tomorrow = now
                .date_naive()
                .checked_add_days(Days::new(1))
                .ok_or("Reminder date exceeds maximum supported timer limit")?;
            (tomorrow, 1usize, NaiveTime::from_hms_opt(9, 0, 0).unwrap())
        } else if word == "tonight" {
            (
                now.date_naive(),
                1usize,
                NaiveTime::from_hms_opt(20, 0, 0).unwrap(),
            )
        } else if word == "this"
            && i + 1 < lower.len()
            && lower[i + 1].trim_end_matches([',', '.', '!', '?']) == "evening"
        {
            (
                now.date_naive(),
                2usize,
                NaiveTime::from_hms_opt(18, 0, 0).unwrap(),
            )
        } else if let Some(wd) = parse_weekday(word) {
            let has_mod = i > 0 && matches!(lower[i - 1].as_str(), "next" | "this" | "on");
            let mut days_ahead = (wd.num_days_from_monday() as i64
                - now.weekday().num_days_from_monday() as i64)
                .rem_euclid(7);
            if days_ahead == 0 {
                days_ahead = 7;
            }
            let start_idx = if has_mod { i - 1 } else { i };
            let span = (i - start_idx) + 1;
            let (time, t_used) = try_time_at(i + 1).unwrap_or((
                NaiveTime::from_hms_opt(9, 0, 0).unwrap(),
                0,
            ));
            let date = now
                .date_naive()
                .checked_add_days(Days::new(days_ahead as u64))
                .ok_or("Reminder date exceeds maximum supported timer limit")?;
            let dt = resolve_local(date, time).ok_or("Invalid local date")?;
            let topic = clean_topic(&format!(
                "{} {}",
                tokens[..start_idx].join(" "),
                tokens[start_idx + span + t_used..].join(" ")
            ));
            return validate_scheduled_target(topic, dt, now);
        } else {
            continue;
        };

        let (time, t_used) = try_time_at(i + base_len).unwrap_or((default_time, 0));
        let mut dt = resolve_local(date, time).ok_or("Invalid local date")?;
        if word == "today" && dt <= now {
            let next_date = date
                .checked_add_days(Days::new(1))
                .ok_or("Reminder date exceeds maximum supported timer limit")?;
            dt = resolve_local(next_date, time).ok_or("Invalid local date")?;
        }
        let topic = clean_topic(&format!(
            "{} {}",
            tokens[..i].join(" "),
            tokens[i + base_len + t_used..].join(" ")
        ));
        return validate_scheduled_target(topic, dt, now);
    }

    // 4. Bare "[at] <time>"
    for i in 0..lower.len() {
        if let Some((time, used)) = try_time_at(i) {
            let mut date = now.date_naive();
            let mut dt = resolve_local(date, time).ok_or("Invalid local time")?;
            if dt <= now {
                date = date
                    .checked_add_days(Days::new(1))
                    .ok_or("Reminder date exceeds maximum supported timer limit")?;
                dt = resolve_local(date, time).ok_or("Invalid local time")?;
            }
            let topic = clean_topic(&format!(
                "{} {}",
                tokens[..i].join(" "),
                tokens[i + used..].join(" ")
            ));
            return validate_scheduled_target(topic, dt, now);
        }
    }

    Err("Oops. Did you specify a time you would like to be notified?".into())
}
