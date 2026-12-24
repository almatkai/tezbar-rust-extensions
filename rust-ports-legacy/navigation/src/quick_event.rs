#[cfg(not(target_os = "macos"))]
use crate::acknowledged;
use crate::{text, Submissions};
use chrono::{
    DateTime, Datelike, Duration, FixedOffset, Local, NaiveDate, NaiveTime, TimeZone, Utc, Weekday,
};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::LazyLock;
use tezbar_extension_sdk::{unchanged, view, BoxFuture, CoreResult, Extension, ExtensionContext};
use uuid::Uuid;

static LOCATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|\s)@(?:\(([^)]+)\)|([^\s@]+))").unwrap());
static DATE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:on\s+)?(today|tomorrow|yesterday|(?:next\s+)?(?:Monday|Tuesday|Wednesday|Thursday|Friday|Saturday|Sunday)|\d{4}-\d{2}-\d{2})\b").unwrap()
});
const CLOCK: &str = r"\d{1,2}(?:[hu:]\d{2}|[hu])?(?:\s*(?:am|pm))?";
static TIME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?i)\b(?:from\s+|at\s+)?({CLOCK})(?:\s*(?:to|[-–])\s*({CLOCK}))?\b"
    ))
    .unwrap()
});
static CLOCK_PARTS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(\d{1,2})(?:[hu:](\d{2})|[hu])?\s*(am|pm)?$").unwrap());
static ZONE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:(?:UTC|GMT|UT)(?:\s*[+-]\s*\d{1,2}(?::?\d{2})?)?|ET|EST|EDT|CT|CST|CDT|MT|MST|MDT|PT|PST|PDT|AKST|AKDT|HST|HDT|BST|CET|CEST|EET|EEST|WET|WEST|MSK|TRT|IST|JST|KST|SGT|HKT|PHT|ICT|WIB|GST|PKT|AEST|AEDT|ACST|ACDT|AWST|NZST|NZDT)\b").unwrap()
});
static ALARM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?i)\s+(?:with\s+(?:a\s+)?((?:\d+\s*[mhdw]\s*(?:,\s*|and\s+))*\d+\s*[mhdw])\s+(?:reminders?|alerts?)|(?:remind me|alert me|reminder)\s+(\d+\s*[mhdw])(?:\s+(before|after)(?:\s+the event)?)?)\s*$"
).unwrap()
});
static OFFSET: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(\d+)\s*([mhdw])").unwrap());

#[derive(Serialize, Deserialize, Debug, PartialEq)]
struct Event {
    title: String,
    location: String,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    all_day: Option<NaiveDate>,
    alarms: Vec<i64>,
    zone: Option<String>,
}

fn day(value: &str, today: NaiveDate) -> Result<NaiveDate, String> {
    let lower = value.to_ascii_lowercase();
    match lower.as_str() {
        "today" => Ok(today),
        "tomorrow" => today.succ_opt().ok_or("Invalid date".into()),
        "yesterday" => today.pred_opt().ok_or("Invalid date".into()),
        _ if lower.contains('-') => NaiveDate::parse_from_str(&lower, "%Y-%m-%d")
            .map_err(|_| "Enter a valid calendar date.".into()),
        _ => {
            let (next, name) = lower
                .strip_prefix("next ")
                .map_or((false, lower.as_str()), |name| (true, name));
            let weekday = name.parse::<Weekday>().map_err(|_| "Invalid weekday")?;
            let delta = (weekday.num_days_from_monday() as i64
                - today.weekday().num_days_from_monday() as i64)
                .rem_euclid(7);
            Ok(today + Duration::days(if next && delta == 0 { 7 } else { delta }))
        }
    }
}

fn clock(value: &str, inherit: Option<&str>) -> Result<NaiveTime, String> {
    let parts = CLOCK_PARTS.captures(value.trim()).ok_or("Invalid time")?;
    let mut hour = parts[1].parse::<u32>().map_err(|_| "Invalid hour")?;
    let minute = parts
        .get(2)
        .and_then(|m| m.as_str().parse().ok())
        .unwrap_or(0);
    if let Some(suffix) = parts.get(3).map(|m| m.as_str()).or(inherit) {
        if !(1..=12).contains(&hour) {
            return Err("Use a 1–12 hour with AM or PM.".into());
        }
        hour = hour % 12
            + if suffix.eq_ignore_ascii_case("pm") {
                12
            } else {
                0
            };
    }
    NaiveTime::from_hms_opt(hour, minute, 0).ok_or("Enter a valid time.".into())
}

fn fixed_zone(label: &str) -> Result<FixedOffset, String> {
    let clean: String = label.chars().filter(|c| !c.is_whitespace()).collect();
    let minute =
        if let Some((index, sign)) = clean.char_indices().find(|(_, c)| matches!(c, '+' | '-')) {
            let digits = clean[index + 1..].replace(':', "");
            let (h, m) = digits.split_at(if digits.len() > 2 {
                digits.len() - 2
            } else {
                digits.len()
            });
            let h = h.parse::<i32>().map_err(|_| "Invalid UTC offset")?;
            let m = if m.is_empty() {
                0
            } else {
                m.parse::<i32>().map_err(|_| "Invalid UTC offset")?
            };
            if h > 23 || m > 59 {
                return Err("Invalid UTC offset.".into());
            }
            (h * 60 + m) * if sign == '-' { -1 } else { 1 }
        } else {
            0
        };
    FixedOffset::east_opt(minute * 60).ok_or("Invalid UTC offset.".into())
}

fn named_zone(label: &str) -> Option<chrono_tz::Tz> {
    use chrono_tz::{America, Asia, Australia, Europe, Pacific};
    Some(match label {
        "ET" | "EST" | "EDT" => America::New_York,
        "CT" | "CST" | "CDT" => America::Chicago,
        "MT" | "MST" | "MDT" => America::Denver,
        "PT" | "PST" | "PDT" => America::Los_Angeles,
        "AKST" | "AKDT" => America::Anchorage,
        "HST" | "HDT" => Pacific::Honolulu,
        "BST" => Europe::London,
        "CET" | "CEST" => Europe::Paris,
        "EET" | "EEST" => Europe::Athens,
        "WET" | "WEST" => Europe::Lisbon,
        "MSK" => Europe::Moscow,
        "TRT" => Europe::Istanbul,
        "IST" => Asia::Kolkata,
        "JST" => Asia::Tokyo,
        "KST" => Asia::Seoul,
        "SGT" => Asia::Singapore,
        "HKT" => Asia::Hong_Kong,
        "PHT" => Asia::Manila,
        "ICT" => Asia::Bangkok,
        "WIB" => Asia::Jakarta,
        "GST" => Asia::Dubai,
        "PKT" => Asia::Karachi,
        "AEST" | "AEDT" => Australia::Sydney,
        "ACST" | "ACDT" => Australia::Adelaide,
        "AWST" => Australia::Perth,
        "NZST" | "NZDT" => Pacific::Auckland,
        _ => return None,
    })
}

fn parse<T: TimeZone>(query: &str, now: DateTime<T>) -> Result<Event, String> {
    if query.len() > 2048 || query.chars().any(char::is_control) {
        return Err("Enter a single line of up to 2,048 bytes.".into());
    }
    let mut input = query.to_owned();
    let mut alarms = Vec::new();
    while let Some(c) = ALARM.captures(&input) {
        let durations = c.get(1).or_else(|| c.get(2)).unwrap().as_str();
        let sign = if c
            .get(3)
            .is_some_and(|m| m.as_str().eq_ignore_ascii_case("after"))
        {
            1
        } else {
            -1
        };
        for m in OFFSET.captures_iter(durations) {
            let factor = match m[2].to_ascii_lowercase().as_str() {
                "h" => 60,
                "d" => 1440,
                "w" => 10080,
                _ => 1,
            };
            let n = m[1]
                .parse::<i64>()
                .unwrap_or(i64::MAX)
                .saturating_mul(factor);
            if n > 525600 || alarms.len() >= 10 {
                return Err("Use up to ten reminders within one year of the event.".into());
            }
            alarms.push(sign * n);
        }
        input.truncate(c.get(0).unwrap().start());
    }
    alarms.sort_unstable();
    alarms.dedup();
    let mut location = String::new();
    if let Some(c) = LOCATION.captures(&input) {
        location = c.get(1).or_else(|| c.get(2)).unwrap().as_str().into();
        input.replace_range(c.get(0).unwrap().range(), " ");
    }
    let mut date = None;
    if let Some(c) = DATE.captures(&input) {
        date = Some(day(&c[1], now.date_naive())?);
        input.replace_range(c.get(0).unwrap().range(), " ");
    }
    let default_date = (now.naive_local() + Duration::minutes(30))
        .and_utc()
        .timestamp()
        .div_euclid(1800)
        * 1800;
    let next = DateTime::from_timestamp(default_date, 0)
        .ok_or("Invalid date")?
        .naive_utc();
    let zone = ZONE
        .find(&input)
        .map(|m| (m.range(), m.as_str().to_ascii_uppercase()));
    let zone = zone.map(|(range, name)| {
        input.replace_range(range, " ");
        name
    });
    let (start, end, all_day) = if let Some(c) = TIME.captures_iter(&input).find(|c| {
        let m = c.get(0).unwrap().as_str().to_ascii_lowercase();
        m.starts_with("at ")
            || m.starts_with("from ")
            || c.get(2).is_some()
            || c[1].contains(':')
            || c[1].to_ascii_lowercase().contains(['h', 'u'])
            || ["am", "pm"]
                .iter()
                .any(|suffix| c[1].to_ascii_lowercase().ends_with(suffix))
    }) {
        let first = &c[1];
        let end_clock = c.get(2).map(|m| m.as_str());
        let suffix = |s: &str| {
            ["am", "pm"]
                .into_iter()
                .find(|end| s.to_ascii_lowercase().ends_with(end))
        };
        let start_clock = clock(first, end_clock.and_then(suffix))?;
        let end_time = end_clock.map(|s| clock(s, suffix(first))).transpose()?;
        let date = date.unwrap_or(now.date_naive());
        let to_utc = |d: NaiveDate, t: NaiveTime| {
            let dt = d.and_time(t);
            let resolved = match zone.as_deref() {
                Some(z) if named_zone(z).is_some() => named_zone(z)
                    .unwrap()
                    .from_local_datetime(&dt)
                    .single()
                    .map(|v| v.to_utc()),
                Some(z) => fixed_zone(z)?
                    .from_local_datetime(&dt)
                    .single()
                    .map(|v| v.to_utc()),
                None => now
                    .timezone()
                    .from_local_datetime(&dt)
                    .single()
                    .map(|v| v.to_utc()),
            };
            resolved.ok_or_else(|| {
                "Time is ambiguous or unavailable locally. Specify a UTC offset.".to_owned()
            })
        };
        let start = to_utc(date, start_clock)?;
        let end = match end_time {
            Some(t) => to_utc(
                if t < start_clock {
                    date.succ_opt().ok_or("Invalid end date")?
                } else {
                    date
                },
                t,
            )?,
            None => start + Duration::hours(1),
        };
        if end <= start {
            return Err("End time must be after the start time.".into());
        }
        input.replace_range(c.get(0).unwrap().range(), " ");
        (start, end, None)
    } else if let Some(date) = date {
        let next_day = date.succ_opt().ok_or("Invalid end date")?;
        let midnight = |d: NaiveDate| {
            now.timezone()
                .from_local_datetime(&d.and_time(NaiveTime::MIN))
                .earliest()
                .map(|v| v.to_utc())
        };
        (
            midnight(date).ok_or("Date unavailable locally")?,
            midnight(next_day).ok_or("Date unavailable locally")?,
            Some(date),
        )
    } else {
        let start = now
            .timezone()
            .from_local_datetime(&next)
            .earliest()
            .ok_or("Enter a time with a UTC offset.")?
            .to_utc();
        (start, start + Duration::hours(1), None)
    };
    let title = input.split_whitespace().collect::<Vec<_>>().join(" ");
    Ok(Event {
        title: if title.is_empty() {
            "Untitled event".into()
        } else {
            title
        },
        location,
        start,
        end,
        all_day,
        alarms,
        zone,
    })
}

#[cfg(any(not(target_os = "macos"), test))]
fn ics(event: &Event, stamp: DateTime<Utc>) -> String {
    fn escape(s: &str) -> String {
        s.replace('\\', "\\\\")
            .replace(',', "\\,")
            .replace(';', "\\;")
            .replace('\n', "\\n")
            .replace('\r', "")
    }
    let fmt = "%Y%m%dT%H%M%SZ";
    let mut lines = vec![
        "BEGIN:VCALENDAR".into(),
        "VERSION:2.0".into(),
        "PRODID:-//Tezbar//Quick Event//EN".into(),
        "BEGIN:VEVENT".into(),
        format!("UID:{}@tezbar", Uuid::new_v4()),
        format!("DTSTAMP:{}", stamp.format(fmt)),
        format!("SUMMARY:{}", escape(&event.title)),
        format!("LOCATION:{}", escape(&event.location)),
    ];
    if let Some(date) = event.all_day {
        lines.push(format!("DTSTART;VALUE=DATE:{}", date.format("%Y%m%d")));
        lines.push(format!(
            "DTEND;VALUE=DATE:{}",
            (date + Duration::days(1)).format("%Y%m%d")
        ));
    } else {
        lines.push(format!("DTSTART:{}", event.start.format(fmt)));
        lines.push(format!("DTEND:{}", event.end.format(fmt)));
    }
    for alarm in &event.alarms {
        let trigger = if *alarm < 0 {
            format!("-PT{}M", -alarm)
        } else {
            format!("PT{alarm}M")
        };
        lines.extend([
            "BEGIN:VALARM".into(),
            format!("TRIGGER:{trigger}"),
            "ACTION:DISPLAY".into(),
            format!("DESCRIPTION:{}", escape(&event.title)),
            "END:VALARM".into(),
        ]);
    }
    lines.extend(["END:VEVENT".into(), "END:VCALENDAR".into()]);
    let mut out = String::new();
    for line in lines {
        let mut bytes = 0;
        for ch in line.chars() {
            if bytes + ch.len_utf8() > 75 {
                out.push_str("\r\n ");
                bytes = 1;
            }
            out.push(ch);
            bytes += ch.len_utf8();
        }
        out.push_str("\r\n");
    }
    out
}

#[cfg(target_os = "macos")]
async fn dispatch(
    _: &ExtensionContext,
    event: &Event,
    calendar: &str,
    focus: bool,
) -> Result<&'static str, String> {
    const SCRIPT: &str = r#"function run(argv) {
      const [title, location, start, end, allDay, name, alarms, focus] = JSON.parse(argv[0]);
      const app = Application("Calendar");
      const matches = app.calendars.whose({name: name})();
      if (matches.length !== 1) return "calendar";
      const begin = new Date(start);
      const event = app.Event({summary: title, location, startDate: begin, endDate: new Date(end), alldayEvent: allDay});
      matches[0].events.push(event);
      for (const offset of alarms) event.displayAlarms.push(app.DisplayAlarm({triggerInterval: offset}));
      if (focus) { app.activate(); app.viewCalendar({at: begin}); }
      return "created";
    }"#;
    let args = json!([
        event.title,
        event.location,
        event.start.timestamp_millis(),
        event.end.timestamp_millis(),
        event.all_day.is_some(),
        calendar,
        event.alarms,
        focus
    ]);
    let out = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        tokio::process::Command::new("/usr/bin/osascript")
            .args(["-l", "JavaScript", "-e", SCRIPT, "--", &args.to_string()])
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| "Calendar timed out. Check Calendar before creating the event again.")?
    .map_err(|_| "Could not start Calendar automation.")?;
    match (out.status.success(), String::from_utf8_lossy(&out.stdout).trim()) {
        (true, "created") => Ok("Event created in Calendar."),
        (true, "calendar") => Err("Calendar name was missing or matched more than one calendar. Check your preferences.".into()),
        _ => Err("Calendar did not confirm the event. Check Automation permission and check Calendar before trying again.".into()),
    }
}

#[cfg(not(target_os = "macos"))]
async fn dispatch(
    ctx: &ExtensionContext,
    event: &Event,
    _: &str,
    _: bool,
) -> Result<&'static str, String> {
    use std::io::Write;
    let err = || "Could not write the calendar draft.".to_owned();
    let mut file = tempfile::Builder::new()
        .prefix("quick-event-")
        .suffix(".ics")
        .tempfile_in(&ctx.paths.temp_dir)
        .map_err(|_| err())?;
    file.write_all(ics(event, Utc::now()).as_bytes())
        .map_err(|_| err())?;
    let (_, path) = file.keep().map_err(|_| err())?;
    let result = tezbar_extension_sdk::open(ctx, &path.to_string_lossy()).await;
    if result.as_ref().is_ok_and(acknowledged) {
        Ok("Calendar draft opened. Review and save it in your calendar app.")
    } else {
        let _ = std::fs::remove_file(path);
        Err("Could not open a calendar app for this draft.".into())
    }
}

#[derive(Default)]
pub struct Adapter {
    submitted: Submissions,
}

fn render(state: &Value, message: Option<&str>) -> Value {
    let mut children = Vec::new();
    let mut actions = Vec::new();
    if let Ok(event) = serde_json::from_value::<Event>(state["event"].clone()) {
        let ids = state["calendars"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(i, name)| {
                let id = format!("{}:{i}", text(state, "revision"));
                let title = if cfg!(target_os = "macos") {
                    format!("Add to '{}' Calendar", name.as_str().unwrap_or_default())
                } else {
                    "Open Calendar Draft".into()
                };
                actions.push(json!({"id":id,"title":title,"kind":"action"}));
                id
            })
            .collect::<Vec<_>>();
        let time = event
            .all_day
            .map(|d| format!("{d} · All day"))
            .unwrap_or_else(|| {
                let start = event.start.with_timezone(&Local);
                let end = event.end.with_timezone(&Local);
                format!(
                    "{} – {}",
                    start.format("%F %H:%M"),
                    end.format(if start.date_naive() == end.date_naive() {
                        "%H:%M"
                    } else {
                        "%F %H:%M"
                    })
                )
            });
        let mut tags = event
            .alarms
            .iter()
            .map(|m| json!({"text":format!("{m:+} min")}))
            .collect::<Vec<_>>();
        if let Some(zone) = &event.zone {
            tags.push(json!({"text":zone}));
        }
        if !event.location.is_empty() {
            tags.push(json!({"text":event.location}));
        }
        children.push(json!({"type":"List.Item","props":{"id":"preview","title":event.title,"subtitle":time,"accessories":tags,"actionIds":ids}}));
        if ids.is_empty() {
            children.push(json!({"type":"List.EmptyView","props":{"title":"Set your calendar names in extension preferences."}}));
        }
    } else {
        children.push(json!({"type":"List.EmptyView","props":{"title":message.unwrap_or("Describe your event")}}));
    }
    let mut result = view(
        "Quick Event",
        json!({"type":"List","props":{"searchBarPlaceholder":"Lunch tomorrow at 1pm","searchText":state["query"],"__hasServerSearch":true,"filtering":false},"children":children}),
        actions,
    );
    if let Some(message) = message {
        result["message"] = json!(message);
    }
    result
}

impl Extension for Adapter {
    fn id(&self) -> &'static str {
        "com.tezbar.native.quick-event"
    }
    fn version(&self) -> &'static str {
        "0.1.0"
    }
    fn commands(&self) -> &'static [&'static str] {
        &["index"]
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        _: &'a str,
        op: &'a str,
        p: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            let session = text(p, "sessionId");
            match op {
                "extension:dispose-session" => self.submitted.dispose(session),
                "extension:run-command" | "extension:search-text-changed" => {
                    let query = text(p, "searchText").trim();
                    let calendars: Vec<_> = if cfg!(target_os = "macos") {
                        text(&p["preferences"], "calendars")
                            .split(',')
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .take(32)
                            .collect()
                    } else {
                        vec![""]
                    };
                    *state = json!({"query":query,"revision":Uuid::new_v4().to_string(),"calendars":calendars});
                    if !query.is_empty() {
                        match parse(query, Local::now()) {
                            Ok(event) => state["event"] = json!(event),
                            Err(error) => return Ok(render(state, Some(&error))),
                        }
                    }
                    return Ok(render(state, None));
                }
                "extension:invoke-action" => {
                    let revision = text(state, "revision");
                    let Some((issued, index)) = text(p, "actionId").split_once(':') else {
                        return Ok(unchanged());
                    };
                    let index = index.parse::<usize>().ok();
                    let calendars = state["calendars"].as_array();
                    let name = index
                        .and_then(|i| calendars.and_then(|a| a.get(i)))
                        .and_then(Value::as_str);
                    if revision != issued || name.is_none() {
                        return Ok(unchanged());
                    }
                    let event: Event = serde_json::from_value(state["event"].clone())
                        .map_err(|_| "Event preview is unavailable.")?;
                    let result = if self.submitted.claim(session, revision) {
                        dispatch(
                            ctx,
                            &event,
                            name.unwrap(),
                            p["preferences"]["focus"] == true,
                        )
                        .await
                    } else {
                        Err("This event was already submitted. Check your calendar before creating it again.".into())
                    };
                    state["event"] = Value::Null;
                    state["revision"] = Value::Null;
                    let message = match result {
                        Ok(message) => message.into(),
                        Err(error) => error,
                    };
                    return Ok(render(state, Some(&message)));
                }
                _ => {}
            }
            Ok(unchanged())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timed_event_with_location_offset_and_alarms() {
        let now = Utc.with_ymd_and_hms(2026, 12, 5, 12, 0, 0).unwrap();
        let event = parse(
            "Lunch tomorrow from 1 to 2pm UTC+05:30 @(Room 1) with 15m and 1h reminders",
            now,
        )
        .unwrap();
        assert_eq!(event.title, "Lunch");
        assert_eq!(event.location, "Room 1");
        assert_eq!(event.start.to_rfc3339(), "2026-12-06T07:30:00+00:00");
        assert_eq!(event.end.to_rfc3339(), "2026-12-06T08:30:00+00:00");
        assert_eq!(event.alarms, vec![-60, -15]);
    }

    #[test]
    fn all_day_import_escapes_text_and_folds_utf8() {
        let now = Utc.with_ymd_and_hms(2026, 12, 5, 12, 0, 0).unwrap();
        let event = parse(&format!("Holiday, {}; tomorrow", "é".repeat(50)), now).unwrap();
        let wire = ics(&event, now);
        assert!(wire.contains("DTSTART;VALUE=DATE:20261206\r\nDTEND;VALUE=DATE:20261207"));
        assert!(wire
            .replace("\r\n ", "")
            .contains(&format!("SUMMARY:Holiday\\, {}\\;", "é".repeat(50))));
        assert!(wire.split("\r\n").all(|line| line.len() <= 75));
        assert!(parse("Lunch at 25:10", now).is_err());
        assert!(parse("Lunch 2026-02-30", now).is_err());
    }

    #[test]
    fn eastern_time_uses_the_event_dates_daylight_offset() {
        let now = Utc.with_ymd_and_hms(2026, 12, 5, 12, 0, 0).unwrap();
        let winter = parse("Movie at 7pm ET on Friday", now).unwrap();
        assert_eq!(winter.start.to_rfc3339(), "2026-12-12T00:00:00+00:00");
        let summer = parse("Movie at 7pm ET on 2027-06-05", now).unwrap();
        assert_eq!(summer.start.to_rfc3339(), "2027-06-05T23:00:00+00:00");
    }
}
