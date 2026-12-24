//! Finds the meeting that runs now, or the next one within a day, in an iCalendar feed.
use chrono::{DateTime, Datelike, Days, Duration, FixedOffset, Local, LocalResult, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc, Weekday};
use chrono_tz::Tz;
use std::collections::BTreeMap;
use tezbar_port_kit::ui;

#[derive(Debug, Clone, PartialEq)]
pub struct Meeting {
    pub title: String,
    pub agenda: String,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
}

struct Property {
    name: String,
    params: BTreeMap<String, String>,
    value: String,
}

/// The change of a time zone to summer or winter time, as far as a feed describes it.
struct Change {
    start: NaiveDateTime,
    offset: FixedOffset,
    rule: Option<Rule>,
}

type Zones = BTreeMap<String, Vec<Change>>;

#[derive(Clone)]
enum Zone {
    Utc,
    Named(Tz),
    Described(String),
    Local,
}

#[derive(Clone)]
struct Stamp {
    at: NaiveDateTime,
    zone: Zone,
    /// A date without a time.
    day: bool,
}

#[derive(Default)]
struct Event {
    uid: String,
    title: String,
    agenda: String,
    canceled: bool,
    start: Option<Stamp>,
    end: Option<Stamp>,
    length: Option<Duration>,
    rule: Option<Rule>,
    except: Vec<Stamp>,
    extra: Vec<Stamp>,
    replaces: Option<Stamp>,
}

#[derive(Default, Debug)]
struct Rule {
    freq: String,
    interval: i64,
    count: Option<usize>,
    until: Option<String>,
    months: Vec<u32>,
    month_days: Vec<i32>,
    /// The number is the place in the month, 0 for every one.
    weekdays: Vec<(i32, Weekday)>,
    places: Vec<i32>,
    week_start: Option<Weekday>,
}

/// A line may go on in the next one, which then starts with a space.
fn lines(feed: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for line in feed.lines() {
        match (line.strip_prefix([' ', '\t']), out.last_mut()) {
            (Some(rest), Some(last)) => last.push_str(rest),
            _ => out.push(line.to_owned()),
        }
    }
    out
}

fn property(line: &str) -> Option<Property> {
    let mut quoted = false;
    let colon = line.char_indices().find(|(_, c)| {
        quoted ^= *c == '"';
        *c == ':' && !quoted
    })?;
    let (head, value) = (line.get(..colon.0)?, line.get(colon.0 + 1..)?);
    let mut parts = head.split(';');
    let name = parts.next()?.trim().to_uppercase();
    let params = parts.filter_map(|p| p.split_once('=')).map(|(k, v)| (k.to_uppercase(), v.trim_matches('"').to_owned())).collect();
    Some(Property { name, params, value: value.trim().to_owned() })
}

fn plain(value: &str) -> String {
    let mut out = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('n' | 'N') => out.push('\n'),
                Some(other) => out.push(other),
                None => {}
            },
            c => out.push(c),
        }
    }
    out
}

fn date(raw: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(raw.get(..8)?, "%Y%m%d").ok()
}

fn stamp(raw: &str, params: &BTreeMap<String, String>) -> Option<Stamp> {
    let raw = raw.trim();
    let day = date(raw)?;
    if params.get("VALUE").is_some_and(|v| v == "DATE") || !raw.contains('T') {
        return Some(Stamp { at: day.and_time(NaiveTime::MIN), zone: Zone::Local, day: true });
    }
    let time = NaiveTime::parse_from_str(raw.get(9..15)?, "%H%M%S").ok()?;
    let zone = if raw.ends_with(['Z', 'z']) {
        Zone::Utc
    } else {
        params.get("TZID").map_or(Zone::Local, |id| {
            // Some programs write `/their.name/Europe/Berlin`.
            let tail = id.rsplitn(3, '/').take(2).collect::<Vec<_>>();
            let short = tail.into_iter().rev().collect::<Vec<_>>().join("/");
            id.parse().or_else(|_| short.parse()).map_or_else(|_| Zone::Described(id.clone()), Zone::Named)
        })
    };
    Some(Stamp { at: day.and_time(time), zone, day: false })
}

fn stamps(p: &Property) -> impl Iterator<Item = Stamp> + '_ {
    p.value.split(',').filter_map(|v| stamp(v.split('/').next()?, &p.params))
}

/// `P1DT2H30M`
fn length(raw: &str) -> Option<Duration> {
    let mut total = 0i64;
    let mut number = String::new();
    for c in raw.trim().strip_prefix(['+', '-']).unwrap_or(raw.trim()).chars() {
        let unit = match c {
            '0'..='9' => {
                number.push(c);
                continue;
            }
            'P' | 'T' => continue,
            'W' => 604_800,
            'D' => 86_400,
            'H' => 3600,
            'M' => 60,
            'S' => 1,
            _ => return None,
        };
        total = total.checked_add(number.parse::<i64>().ok()?.checked_mul(unit)?)?;
        number.clear();
    }
    Duration::try_seconds(total)
}

fn offset(raw: &str) -> Option<FixedOffset> {
    let digits = raw.trim().trim_start_matches(['+', '-']);
    let part = |from: usize| digits.get(from..from + 2).and_then(|s| s.parse::<i32>().ok());
    let seconds = part(0)? * 3600 + part(2)? * 60 + part(4).unwrap_or(0);
    FixedOffset::east_opt(if raw.trim().starts_with('-') { -seconds } else { seconds })
}

fn weekday(raw: &str) -> Option<Weekday> {
    Some(match raw {
        "MO" => Weekday::Mon,
        "TU" => Weekday::Tue,
        "WE" => Weekday::Wed,
        "TH" => Weekday::Thu,
        "FR" => Weekday::Fri,
        "SA" => Weekday::Sat,
        "SU" => Weekday::Sun,
        _ => return None,
    })
}

fn month_length(year: i32, month: u32) -> u32 {
    let next = if month >= 12 { NaiveDate::from_ymd_opt(year + 1, 1, 1) } else { NaiveDate::from_ymd_opt(year, month + 1, 1) };
    next.and_then(|d| d.pred_opt()).map_or(28, |d| d.day())
}

impl Rule {
    fn parse(raw: &str) -> Self {
        let mut rule = Self { interval: 1, ..Self::default() };
        for (key, value) in raw.split(';').filter_map(|p| p.split_once('=')) {
            let numbers = || value.split(',').filter_map(|n| n.trim().parse::<i32>().ok());
            match key.trim().to_uppercase().as_str() {
                "FREQ" => rule.freq = value.to_uppercase(),
                "INTERVAL" => rule.interval = value.parse().unwrap_or(1).max(1),
                "COUNT" => rule.count = value.parse().ok(),
                "UNTIL" => rule.until = Some(value.to_owned()),
                "BYMONTH" => rule.months = numbers().filter_map(|n| u32::try_from(n).ok()).collect(),
                "BYMONTHDAY" => rule.month_days = numbers().collect(),
                "BYSETPOS" => rule.places = numbers().collect(),
                "WKST" => rule.week_start = weekday(value),
                "BYDAY" => {
                    rule.weekdays = value
                        .split(',')
                        .filter_map(|d| {
                            let d = d.trim();
                            let split = d.len().checked_sub(2)?;
                            let place = d.get(..split)?;
                            Some((if place.is_empty() { 0 } else { place.parse().ok()? }, weekday(d.get(split..)?)?))
                        })
                        .collect();
                }
                _ => {}
            }
        }
        rule
    }

    /// The days of one month that the rule names.
    fn days(&self, year: i32, month: u32, usual: u32) -> Vec<u32> {
        let last = month_length(year, month);
        let by_date = |day: u32| self.month_days.iter().any(|d| *d == day as i32 || *d == day as i32 - last as i32 - 1);
        let by_weekday = |day: u32| {
            let Some(date) = NaiveDate::from_ymd_opt(year, month, day) else { return false };
            let (from_start, from_end) = ((day as i32 - 1) / 7 + 1, -((last as i32 - day as i32) / 7 + 1));
            self.weekdays.iter().any(|(place, w)| *w == date.weekday() && (*place == 0 || *place == from_start || *place == from_end))
        };
        let days: Vec<u32> = (1..=last)
            .filter(|day| match (self.month_days.is_empty(), self.weekdays.is_empty()) {
                (true, true) => *day == usual,
                (false, true) => by_date(*day),
                (true, false) => by_weekday(*day),
                _ => by_date(*day) && by_weekday(*day),
            })
            .collect();
        if self.places.is_empty() {
            return days;
        }
        let count = days.len() as i32;
        let at = |place: i32| if place > 0 { place - 1 } else { count + place };
        days.iter().enumerate().filter(|(i, _)| self.places.iter().any(|p| at(*p) == *i as i32)).map(|(_, d)| *d).collect()
    }

    fn fits(&self, start: NaiveDate, day: NaiveDate) -> bool {
        if day <= start {
            return day == start;
        }
        let in_month = self.months.is_empty() || self.months.contains(&day.month());
        let days = (day - start).num_days();
        match self.freq.as_str() {
            "DAILY" => {
                days % self.interval == 0
                    && in_month
                    && (self.weekdays.is_empty() || self.weekdays.iter().any(|(_, w)| *w == day.weekday()))
                    && (self.month_days.is_empty() || self.month_days.contains(&(day.day() as i32)))
            }
            "WEEKLY" => {
                let first = self.week_start.unwrap_or(Weekday::Mon);
                let since = |d: NaiveDate| i64::from(d.weekday().days_since(first));
                let weeks = (days + since(start) - since(day)) / 7;
                let wanted = if self.weekdays.is_empty() { day.weekday() == start.weekday() } else { self.weekdays.iter().any(|(_, w)| *w == day.weekday()) };
                weeks % self.interval == 0 && wanted && in_month
            }
            "MONTHLY" => {
                let months = i64::from(day.year() - start.year()) * 12 + i64::from(day.month()) - i64::from(start.month());
                months % self.interval == 0 && in_month && self.days(day.year(), day.month(), start.day()).contains(&day.day())
            }
            "YEARLY" => {
                let month = if self.months.is_empty() { day.month() == start.month() } else { in_month };
                i64::from(day.year() - start.year()) % self.interval == 0 && month && self.days(day.year(), day.month(), start.day()).contains(&day.day())
            }
            _ => false,
        }
    }

    /// The days between `from` and `to` on which it happens.
    fn between(&self, start: NaiveDate, from: NaiveDate, to: NaiveDate) -> Vec<NaiveDate> {
        // With a limited number of times, all earlier ones have to be counted.
        let first = if self.count.is_some() { start } else { from.max(start) };
        let fitting = first.iter_days().take(40_000).take_while(|d| *d <= to).filter(|d| self.fits(start, *d));
        fitting.take(self.count.unwrap_or(usize::MAX)).filter(|d| *d >= from).collect()
    }
}

/// In spring one hour is missing; a time in it means one hour later.
fn fixed<Z: TimeZone>(zone: &Z, at: NaiveDateTime) -> Option<DateTime<Utc>> {
    let found = match zone.from_local_datetime(&at) {
        LocalResult::None => zone.from_local_datetime(&at.checked_add_signed(Duration::hours(1))?).earliest(),
        other => other.earliest(),
    };
    found.map(|t| t.with_timezone(&Utc))
}

/// The latest change of a described zone before `at` says how far it is from UTC.
fn described(changes: &[Change], at: NaiveDateTime) -> Option<DateTime<Utc>> {
    let latest = |change: &Change| -> Option<NaiveDateTime> {
        let Some(rule) = &change.rule else { return (change.start <= at).then_some(change.start) };
        let days = rule.between(change.start.date(), at.date().checked_sub_days(Days::new(400))?, at.date());
        days.into_iter().rev().map(|d| d.and_time(change.start.time())).find(|t| *t <= at)
    };
    let current = changes.iter().filter_map(|c| Some((latest(c)?, c.offset))).max_by_key(|(t, _)| *t);
    let offset = current.map(|(_, o)| o).or_else(|| changes.first().map(|c| c.offset))?;
    fixed(&offset, at)
}

fn moment(stamp: &Stamp, zones: &Zones) -> Option<DateTime<Utc>> {
    match &stamp.zone {
        Zone::Utc => Some(stamp.at.and_utc()),
        Zone::Named(zone) => fixed(zone, stamp.at),
        Zone::Described(id) => zones.get(id).map_or_else(|| fixed(&Local, stamp.at), |changes| described(changes, stamp.at)),
        Zone::Local => fixed(&Local, stamp.at),
    }
}

fn read(feed: &str) -> (Vec<Event>, Zones) {
    let (mut events, mut zones) = (vec![], Zones::new());
    let mut open: Vec<String> = vec![];
    let mut event = Event::default();
    let mut zone = String::new();
    let mut change: (Option<NaiveDateTime>, Option<FixedOffset>, Option<Rule>) = (None, None, None);
    for p in lines(feed).iter().filter_map(|l| property(l)) {
        let place = open.last().map(String::as_str).unwrap_or_default().to_owned();
        match (p.name.as_str(), place.as_str()) {
            ("BEGIN", _) => {
                let what = p.value.to_uppercase();
                match what.as_str() {
                    "VEVENT" => event = Event::default(),
                    "STANDARD" | "DAYLIGHT" => change = (None, None, None),
                    _ => {}
                }
                open.push(what);
            }
            ("END", _) => {
                open.pop();
                match place.as_str() {
                    "VEVENT" => events.push(std::mem::take(&mut event)),
                    "STANDARD" | "DAYLIGHT" => {
                        if let (Some(start), Some(offset), rule) = std::mem::take(&mut change) {
                            zones.entry(zone.clone()).or_default().push(Change { start, offset, rule });
                        }
                    }
                    _ => {}
                }
            }
            ("TZID", "VTIMEZONE") => zone = p.value.clone(),
            ("DTSTART", "STANDARD" | "DAYLIGHT") => change.0 = stamp(&p.value, &p.params).map(|s| s.at),
            ("TZOFFSETTO", "STANDARD" | "DAYLIGHT") => change.1 = offset(&p.value),
            ("RRULE", "STANDARD" | "DAYLIGHT") => change.2 = Some(Rule::parse(&p.value)),
            ("UID", "VEVENT") => event.uid = p.value.clone(),
            ("SUMMARY", "VEVENT") => event.title = plain(&p.value),
            ("DESCRIPTION", "VEVENT") => event.agenda = plain(&p.value),
            ("STATUS", "VEVENT") => event.canceled = p.value.eq_ignore_ascii_case("CANCELLED"),
            ("DTSTART", "VEVENT") => event.start = stamp(&p.value, &p.params),
            ("DTEND", "VEVENT") => event.end = stamp(&p.value, &p.params),
            ("DURATION", "VEVENT") => event.length = length(&p.value),
            ("RRULE", "VEVENT") => event.rule = Some(Rule::parse(&p.value)),
            ("EXDATE", "VEVENT") => event.except.extend(stamps(&p)),
            ("RDATE", "VEVENT") => event.extra.extend(stamps(&p)),
            ("RECURRENCE-ID", "VEVENT") => event.replaces = stamp(&p.value, &p.params),
            _ => {}
        }
    }
    (events, zones)
}

/// When the event starts, over all its repetitions near `now`.
fn starts(event: &Event, start: &Stamp, length: Duration, zones: &Zones, now: DateTime<Utc>) -> Vec<DateTime<Utc>> {
    let Some(first) = moment(start, zones) else { return vec![] };
    let mut out = vec![first];
    if let Some(rule) = &event.rule {
        // Two days more on each side cover every time zone.
        let back = u64::try_from(length.num_days()).unwrap_or(0).min(60) + 2;
        let today = now.date_naive();
        let (Some(from), Some(to)) = (today.checked_sub_days(Days::new(back)), today.checked_add_days(Days::new(3))) else { return out };
        let until = rule.until.as_deref().and_then(|u| stamp(u, &BTreeMap::new()));
        for day in rule.between(start.at.date(), from, to) {
            let this = Stamp { at: day.and_time(start.at.time()), ..start.clone() };
            let Some(at) = moment(&this, zones) else { continue };
            let over = until.as_ref().is_some_and(|u| if u.day { day > u.at.date() } else { moment(u, zones).is_some_and(|u| at > u) });
            if !over {
                out.push(at);
            }
        }
    }
    out.extend(event.extra.iter().filter(|s| !s.day).filter_map(|s| moment(s, zones)));
    out.retain(|at| !event.except.iter().any(|e| if e.day { e.at.date() == at.with_timezone(&Local).date_naive() } else { moment(e, zones) == Some(*at) }));
    out.sort();
    out.dedup();
    out
}

pub fn pick(feed: &str, now: DateTime<Utc>) -> Option<Meeting> {
    let (events, zones) = read(feed);
    let moved: Vec<(&str, DateTime<Utc>)> = events.iter().filter_map(|e| Some((e.uid.as_str(), moment(e.replaces.as_ref()?, &zones)?))).collect();
    let soon = now + Duration::days(1);
    let mut found = vec![];
    for event in events.iter().filter(|e| !e.canceled && !e.title.trim().is_empty()) {
        let Some(start) = event.start.as_ref().filter(|s| !s.day) else { continue };
        let span = event.end.as_ref().and_then(|end| Some(moment(end, &zones)? - moment(start, &zones)?)).or(event.length);
        let length = span.filter(|l| *l > Duration::zero()).unwrap_or(Duration::minutes(30));
        for at in starts(event, start, length, &zones, now) {
            let Some(end) = at.checked_add_signed(length) else { continue };
            let replaced = event.replaces.is_none() && moved.iter().any(|(uid, old)| *uid == event.uid && *old == at);
            if end > now && at < soon && !replaced {
                found.push(Meeting { title: ui::clean_line(&event.title, 300), agenda: ui::bounded(event.agenda.trim(), 600), start: at, end });
            }
        }
    }
    let running = found.iter().filter(|m| m.start <= now).max_by_key(|m| m.start);
    running.or(found.iter().filter(|m| m.start > now).min_by_key(|m| m.start)).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(raw: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(raw).unwrap().with_timezone(&Utc)
    }

    fn event(lines: &str) -> String {
        format!("BEGIN:VEVENT\r\n{}\r\nEND:VEVENT\r\n", lines.replace('\n', "\r\n"))
    }

    fn next(feed: &str, now: &str) -> Option<(String, String)> {
        pick(feed, at(now)).map(|m| (m.title, m.start.format("%Y-%m-%dT%H:%M").to_string()))
    }

    fn found(title: &str, start: &str) -> Option<(String, String)> {
        Some((title.into(), start.into()))
    }

    #[test]
    fn the_running_meeting_comes_before_the_next() {
        let feed = [
            event("SUMMARY:Next\nDTSTART:20260302T110000Z\nDTEND:20260302T113000Z"),
            event("SUMMARY:Лон\n г\\, план 🗓\nDESCRIPTION:One\\nTwo\nDTSTART:20260302T090000Z\nDTEND:20260302T120000Z\nBEGIN:VALARM\nDESCRIPTION:Alarm\nEND:VALARM"),
            event("SUMMARY:Now\nDTSTART:20260302T095500Z\nDURATION:PT1H"),
            event("SUMMARY:Off\nSTATUS:CANCELLED\nDTSTART:20260302T095900Z"),
            event("SUMMARY:Holiday\nDTSTART;VALUE=DATE:20260302"),
            event("SUMMARY: \nDTSTART:20260302T095900Z"),
        ]
        .concat();
        assert_eq!(next(&feed, "2026-03-02T10:00:00Z"), found("Now", "2026-03-02T09:55"));
        let long = pick(&feed, at("2026-03-02T10:56:00Z")).unwrap();
        assert_eq!((long.title.as_str(), long.agenda.as_str()), ("Лонг, план 🗓", "One\nTwo"));
        assert_eq!(next(&feed, "2026-03-02T08:00:00Z"), found("Лонг, план 🗓", "2026-03-02T09:00"));
        assert_eq!(next(&feed, "2026-03-02T12:00:00Z"), None);
        assert_eq!(next("", "2026-03-02T12:00:00Z"), None);
    }

    #[test]
    fn repetitions_follow_the_wall_clock() {
        let weekly = event("UID:a\nSUMMARY:Weekly\nDTSTART;TZID=Europe/Berlin:20260105T100000\nDTEND;TZID=Europe/Berlin:20260105T103000\nRRULE:FREQ=WEEKLY;BYDAY=MO,WE;UNTIL=20261231\nEXDATE;TZID=Europe/Berlin:20260401T100000");
        assert_eq!(next(&weekly, "2026-03-23T00:00:00Z"), found("Weekly", "2026-03-23T09:00"));
        assert_eq!(next(&weekly, "2026-03-30T00:00:00Z"), found("Weekly", "2026-03-30T08:00"));
        assert_eq!(next(&weekly, "2026-04-01T00:00:00Z"), None);
        assert_eq!(next(&weekly, "2027-01-04T00:00:00Z"), None);
        let moved = event("UID:a\nSUMMARY:Weekly moved\nRECURRENCE-ID;TZID=Europe/Berlin:20260330T100000\nDTSTART:20260330T150000Z\nDTEND:20260330T160000Z");
        assert_eq!(next(&format!("{weekly}{moved}"), "2026-03-30T00:00:00Z"), found("Weekly moved", "2026-03-30T15:00"));
        let gone = event("UID:a\nSUMMARY:Weekly\nSTATUS:CANCELLED\nRECURRENCE-ID:20260330T080000Z\nDTSTART:20260330T080000Z");
        assert_eq!(next(&format!("{weekly}{gone}"), "2026-03-30T00:00:00Z"), None);
    }

    #[test]
    fn rules_are_understood() {
        let on = |rule: &str, start: &str, from: &str, to: &str| -> String {
            let day = |raw: &str| date(raw).unwrap();
            Rule::parse(rule).between(day(start), day(from), day(to)).iter().map(|d| d.format("%m%d").to_string()).collect::<Vec<_>>().join(" ")
        };
        assert_eq!(on("FREQ=DAILY;INTERVAL=3;COUNT=3", "20260101", "20260102", "20260131"), "0104 0107");
        assert_eq!(on("FREQ=WEEKLY;INTERVAL=2;BYDAY=TU,SU;WKST=SU", "20260106", "20260101", "20260131"), "0106 0118 0120");
        assert_eq!(on("FREQ=MONTHLY;BYDAY=-1FR", "20260130", "20260201", "20260430"), "0227 0327 0424");
        assert_eq!(on("FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1", "20260130", "20260201", "20260331"), "0227 0331");
        assert_eq!(on("FREQ=MONTHLY;BYMONTHDAY=-1", "20260131", "20260201", "20260331"), "0228 0331");
        assert_eq!(on("FREQ=MONTHLY", "20260131", "20260201", "20260331"), "0331");
        assert_eq!(on("FREQ=YEARLY;BYMONTH=3;BYDAY=2SU", "20070311", "20260101", "20261231"), "0308");
        assert_eq!(on("FREQ=HOURLY", "20260101", "20260101", "20260131"), "0101");
        assert_eq!(on("nonsense;BYDAY=XX,ы", "20260101", "20260102", "20260131"), "");
    }

    #[test]
    fn zones_described_in_the_feed_work() {
        let zone = "BEGIN:VTIMEZONE\nTZID:My Office\nBEGIN:STANDARD\nDTSTART:16011028T030000\nTZOFFSETTO:+0100\nRRULE:FREQ=YEARLY;BYDAY=-1SU;BYMONTH=10\nEND:STANDARD\nBEGIN:DAYLIGHT\nDTSTART:16010325T020000\nTZOFFSETTO:+0200\nRRULE:FREQ=YEARLY;BYDAY=-1SU;BYMONTH=3\nEND:DAYLIGHT\nEND:VTIMEZONE\n";
        let feed = |day: &str| format!("{zone}{}", event(&format!("SUMMARY:X\nDTSTART;TZID=\"My Office\":{day}T100000")));
        assert_eq!(next(&feed("20260302"), "2026-03-02T00:00:00Z"), found("X", "2026-03-02T09:00"));
        assert_eq!(next(&feed("20260702"), "2026-07-02T00:00:00Z"), found("X", "2026-07-02T08:00"));
        // 02:30 does not exist on this day.
        let gap = event("SUMMARY:Y\nDTSTART;TZID=/x.org/Europe/Berlin:20260329T023000");
        assert_eq!(next(&gap, "2026-03-29T00:00:00Z"), found("Y", "2026-03-29T01:30"));
    }

    #[test]
    fn broken_lines_do_no_harm() {
        assert_eq!(length("P1DT2H3M4S"), Some(Duration::seconds(93_784)));
        assert_eq!((length("PXH"), length("P99999999999999999999D")), (None, None));
        assert!(offset("+ы1").is_none() && offset("-0330").is_some());
        assert!(property("нет").is_none());
        for bad in ["DTSTART:20261340T990000Z", "DTSTART:ыыыыыыыы", "DTSTART;TZID=:20260302T1", "RRULE:FREQ=WEEKLY;INTERVAL=0"] {
            assert_eq!(next(&event(&format!("SUMMARY:A\n{bad}")), "2026-03-02T00:00:00Z"), None);
        }
    }
}
