//! The timeline as one picture: a row of hours for every city, with the cursor in the middle.
use super::zones::{self, At, Hours};
use chrono::{DateTime, Datelike, Duration, DurationRound, Timelike, Utc};
use chrono_tz::Tz;

const HOURS: i64 = 24;
const MIDDLE: i64 = 12;
const CELL: f64 = 32.0;
const GAP: f64 = 2.0;
const SIDE: f64 = 12.0;
const TOP: f64 = 48.0;
const ROW: f64 = 68.0;
const BASELINE: f64 = 15.0;
const CELL_TOP: f64 = 24.0;
const LEGEND: f64 = 28.0;
const CHART: f64 = HOURS as f64 * CELL;
const RIGHT: f64 = SIDE + CHART;
const WIDTH: f64 = CHART + 2.0 * SIDE;

/// An extension is not told whether the app is light or dark, so the picture has its own ground.
const STYLE: &str = "<style>
text{font-family:-apple-system,'SF Pro Text','Segoe UI','Helvetica Neue',Arial,sans-serif}
.ground{fill:#1c1c1f}
.title{font-size:17px;fill:#e8e8e8}
.time,.city{font-size:15px;fill:#e8e8e8}
.day{font-size:12px;fill:#ff6363}
.back{fill-opacity:.18}
.badge{font-size:11px;text-anchor:middle}
.gmt{fill:#6ab0ff}
.delta{fill:#d58ae8}
.local{fill:#4cd08f}
.sun{font-size:12px;fill:#9aa0a6}
.arc{fill:none;stroke:#9aa0a6;stroke-width:24;stroke-linecap:round;stroke-linejoin:round}
.at{font-size:12px;fill:#ff7b7b}
.now{font-size:11px;text-anchor:middle;fill:#4cd08f}
.nowline{stroke:#4cd08f;stroke-width:1.5}
.atline{stroke:#ff6363;stroke-width:1.5}
.hour{font-size:13px;text-anchor:middle}
.week{font-size:11px;text-anchor:middle}
.sleep{fill:#313b8f}
.sleep-text{fill:#d5daff}
.between{fill:#4f4321}
.between-text{fill:#ebdda9}
.work{fill:#e9b12f}
.work-text{fill:#2a1f00}
.start{fill:#1b2160}
.start-text{fill:#ffffff}
.legend{font-size:12px;fill:#9aa0a6}
</style>";

pub struct Row {
    pub name: String,
    pub zone: Tz,
    pub base: bool,
    pub local: bool,
    /// Sunrise and sunset, already written out.
    pub sun: Option<(String, String)>,
}

pub struct Timeline {
    pub rows: Vec<Row>,
    /// The zone of the base.
    pub zone: Tz,
    pub now: DateTime<Utc>,
    pub cursor: DateTime<Utc>,
    pub whole_day: bool,
}

/// One decimal is enough for a picture.
fn n(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

fn escape(raw: &str) -> String {
    raw.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// `more` holds further attributes.
fn write(class: &str, x: f64, y: f64, content: &str, more: &str) -> String {
    format!("<text class=\"{class}\" x=\"{}\" y=\"{}\"{more}>{}</text>", n(x), n(y), escape(content))
}

const BOLD: &str = " font-weight=\"bold\"";

/// About how wide a text is; a picture cannot measure it.
fn width(text: &str, size: f64) -> f64 {
    let of = |c: char| match c {
        '0'..='9' => 0.6,
        'i' | 'l' | 'j' | '.' | ',' | ':' | '\'' | '|' | '!' | 't' | 'f' | ' ' => 0.28,
        'r' => 0.38,
        'm' | 'w' | 'M' | 'W' => 0.88,
        'A'..='Z' => 0.68,
        _ => 0.56,
    };
    text.chars().map(of).sum::<f64>() * size
}

fn badge_width(text: &str) -> f64 {
    width(text, 11.0) * 1.1 + 16.0
}

fn arc(rises: bool, x: f64, y: f64) -> String {
    let arrow = if rises { "M138 98V32 M108 62L138 32L168 62" } else { "M138 32V98 M108 68L138 98L168 68" };
    format!(
        "<g class=\"arc\" transform=\"translate({} {}) scale(0.058)\"><path d=\"M15 222H260 M30 182H58 M218 182H246 M68 110L86 128 M212 110L194 128 {arrow}\"/><circle cx=\"140\" cy=\"175\" r=\"48\"/></g>",
        n(x),
        n(y)
    )
}

/// Where the time at the cursor stands: beside its line, away from the line of now, and between
/// the texts at the left and the right. Returns the place and whether the text ends there.
fn beside(cursor: f64, now: Option<f64>, wide: f64, least: f64, most: f64) -> (f64, bool) {
    let sides = [(cursor + 4.0, cursor + 4.0 + wide, false), (cursor - 4.0 - wide, cursor - 4.0, true)];
    let inside = |(left, right, _): &&(f64, f64, bool)| *left >= least && *right <= most;
    let clear = |(left, right, _): &&(f64, f64, bool)| now.is_none_or(|now| now < left - 2.0 || now > right + 2.0);
    let ordered = if now.is_some_and(|now| now > cursor) { [&sides[1], &sides[0]] } else { [&sides[0], &sides[1]] };
    let found = ordered.iter().find(|side| inside(side) && clear(side)).or_else(|| ordered.iter().find(|side| inside(side)));
    match found {
        Some((left, right, ends)) => (if *ends { *right } else { *left }, *ends),
        None => ((cursor + 4.0).max(least), false),
    }
}

/// How many days the clock there is ahead.
fn days(there: &At, here: &At) -> String {
    match there.num_days_from_ce() - here.num_days_from_ce() {
        0 => String::new(),
        days => format!("{days:+}"),
    }
}

struct Lines {
    /// The start of the hour in which the cursor is, at the base.
    start: At,
    cursor: Option<f64>,
    now: Option<f64>,
}

struct Columns {
    city: f64,
    badge: f64,
    gmt: f64,
}

impl Timeline {
    fn place(&self, start: &At, at: DateTime<Utc>) -> f64 {
        let hours = (at - start.with_timezone(&Utc)).num_seconds() as f64 / 3600.0;
        SIDE + (MIDDLE as f64 + hours) * CELL
    }

    fn columns(&self) -> Columns {
        let widest = if self.whole_day { "00:00" } else { "00:00 AM" };
        let city = SIDE + width(widest, 15.0) * 1.06 + 8.0;
        let here = self.now.with_timezone(&self.zone);
        let end = |row: &Row| {
            let day = days(&self.now.with_timezone(&row.zone), &here);
            city + width(&row.name, 15.0) + if day.is_empty() { 0.0 } else { 6.0 + width(&day, 12.0) }
        };
        let gmt = |row: &Row| badge_width(&zones::gmt(zones::offset(&self.cursor.with_timezone(&row.zone))));
        Columns { city, badge: self.rows.iter().map(end).fold(0.0, f64::max) + 12.0, gmt: self.rows.iter().map(gmt).fold(0.0, f64::max) }
    }

    fn header(&self, row: &Row, top: f64, lines: &Lines, columns: &Columns) -> String {
        let (now, at) = (self.now.with_timezone(&row.zone), self.cursor.with_timezone(&row.zone));
        let here = self.cursor.with_timezone(&self.zone);
        let baseline = top + BASELINE;
        let mut out = write("time", SIDE + 1.0, baseline, &zones::clock(&now, self.whole_day), BOLD);
        out.push_str(&write("city", columns.city, baseline, &row.name, BOLD));
        let day = days(&now, &self.now.with_timezone(&self.zone));
        if !day.is_empty() {
            out.push_str(&write("day", columns.city + width(&row.name, 15.0) + 6.0, baseline, &day, BOLD));
        }
        let mut badges = vec![("gmt", zones::gmt(zones::offset(&at)), columns.gmt)];
        if !row.base {
            let delta = zones::delta(zones::offset(&at) - zones::offset(&here), false);
            let wide = badge_width(&delta);
            badges.push(("delta", delta, wide));
        }
        if row.local {
            badges.push(("local", "Local".into(), badge_width("Local")));
        }
        let mut x = columns.badge;
        for (kind, label, wide) in badges {
            out.push_str(&format!("<rect class=\"back {kind}\" x=\"{}\" y=\"{}\" width=\"{}\" height=\"19\" rx=\"5\"/>", n(x), n(baseline - 15.0), n(wide)));
            out.push_str(&write(&format!("badge {kind}"), x + wide / 2.0, baseline - 1.6, &label, BOLD));
            x += wide + 6.0;
        }
        let item = 20.0 + width(if self.whole_day { "00:00" } else { "00:00 AM" }, 12.0);
        let (set, rise) = (RIGHT - item, RIGHT - 2.0 * item - 14.0);
        let (rises, sets) = row.sun.as_ref().map_or(("—", "—"), |(rises, sets)| (rises, sets));
        for (at, up, time) in [(rise, true, rises), (set, false, sets)] {
            out.push_str(&arc(up, at, top + 3.0));
            out.push_str(&write("sun", at + 20.0, baseline, time, ""));
        }
        if let Some(cursor) = lines.cursor {
            let time = zones::clock(&at, self.whole_day);
            let (place, ends) = beside(cursor, lines.now, width(&time, 12.0) * 1.1, x + 4.0, rise - 10.0);
            out.push_str(&write("at", place, baseline, &time, &format!("{BOLD} text-anchor=\"{}\"", if ends { "end" } else { "start" })));
        }
        out
    }

    /// Every row has the full hours of its own clock, placed by the moment they begin. So zones with
    /// half hours stay right under the shared cursor.
    fn cells(&self, row: &Row, top: f64, start: &At) -> String {
        let top = top + CELL_TOP;
        let middle = (*start + Duration::minutes(30)).with_timezone(&row.zone);
        let first = middle - Duration::seconds(i64::from(middle.minute() * 60 + middle.second()));
        let mut out = String::new();
        for hour in -MIDDLE - 2..=HOURS - MIDDLE + 1 {
            let begins = first + Duration::hours(hour);
            let x = self.place(start, begins.with_timezone(&Utc));
            let (left, right) = ((x + GAP / 2.0).max(SIDE), (x + CELL - GAP / 2.0).min(RIGHT));
            if right - left < 1.0 {
                continue;
            }
            let class = match zones::hours(begins.hour()) {
                _ if begins.hour() == 0 => "start",
                Hours::Sleep => "sleep",
                Hours::Work => "work",
                Hours::Between => "between",
            };
            out.push_str(&format!("<rect class=\"{class}\" x=\"{}\" y=\"{}\" width=\"{}\" height=\"{CELL}\" rx=\"{}\"/>", n(left), n(top), n(right - left), n(((right - left) / 2.0).min(5.0))));
            // Only whole cells have a text, so that none reaches over the edge.
            if right - left < CELL - GAP - 0.5 {
                continue;
            }
            let center = (x + CELL / 2.0, top + CELL / 2.0);
            if begins.hour() == 0 {
                let turned = format!("{BOLD} transform=\"rotate(-90 {} {})\"", n(center.0), n(center.1));
                out.push_str(&write(&format!("week {class}-text"), center.0, center.1 + 4.0, &begins.format("%a").to_string(), &turned));
            } else {
                let under = begins <= self.cursor && self.cursor < begins + Duration::hours(1);
                out.push_str(&write(&format!("hour {class}-text"), center.0, top + 20.0, &begins.hour().to_string(), if under { BOLD } else { "" }));
            }
        }
        out
    }

    pub fn svg(&self) -> String {
        let cursor = self.cursor.with_timezone(&self.zone);
        let start = cursor - Duration::seconds(i64::from(cursor.minute() * 60 + cursor.second()));
        let shown = |at: DateTime<Utc>| Some(self.place(&start, at)).filter(|x| (SIDE..=RIGHT).contains(x));
        // At the present time there is only the line of now.
        let lines = Lines { cursor: (self.cursor != self.now).then(|| self.place(&start, self.cursor)), now: shown(self.now), start };
        let chart = TOP + self.rows.len() as f64 * ROW - (ROW - CELL_TOP - CELL) + 4.0;
        let height = chart + LEGEND;
        let mut out = format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{WIDTH}\" height=\"{height}\" viewBox=\"0 0 {WIDTH} {height}\">{STYLE}<rect class=\"ground\" width=\"{WIDTH}\" height=\"{height}\" rx=\"10\"/>");
        out.push_str(&write("title", SIDE, 24.0, &cursor.format("%A, %B %-d, %Y").to_string(), BOLD));
        let columns = self.columns();
        for (number, row) in self.rows.iter().enumerate() {
            let top = TOP + number as f64 * ROW;
            out.push_str(&self.header(row, top, &lines, &columns));
            out.push_str(&self.cells(row, top, &lines.start));
        }
        let mut line = |class: &str, x: f64| out.push_str(&format!("<line class=\"{class}\" x1=\"{0}\" y1=\"{1}\" x2=\"{0}\" y2=\"{2}\"/>", n(x), TOP - 6.0, n(chart - 2.0)));
        if let Some(x) = lines.now {
            line("nowline", x);
        }
        if let Some(x) = lines.cursor {
            line("atline", x);
        }
        if let Some(x) = lines.now {
            out.push_str(&write("now", x.clamp(SIDE + 10.0, RIGHT - 10.0), TOP - 9.0, "now", BOLD));
        }
        let mut x = SIDE;
        for (class, label) in [("work", "Work"), ("between", "Early/Late"), ("sleep", "Sleep")] {
            out.push_str(&format!("<rect class=\"{class}\" x=\"{}\" y=\"{}\" width=\"14\" height=\"14\" rx=\"3.5\"/>", n(x), n(chart + 8.0)));
            out.push_str(&write("legend", x + 20.0, chart + 19.0, label, ""));
            x += 38.0 + width(label, 12.0);
        }
        out.push_str("</svg>");
        out
    }
}

/// The present minute. The picture changes once a minute.
pub fn minute() -> DateTime<Utc> {
    let now = Utc::now();
    now.duration_trunc(Duration::minutes(1)).unwrap_or(now)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(name: &str, zone: Tz) -> Row {
        Row { name: name.into(), zone, base: false, local: false, sun: Some(("6:12".into(), "17:40".into())) }
    }

    fn picture(cursor: &str, whole_day: bool) -> String {
        let rows = vec![Row { base: true, local: true, ..row("London <&>", Tz::Europe__London) }, row("Mumbai", Tz::Asia__Kolkata), Row { sun: None, ..row("Honolulu", Tz::Pacific__Honolulu) }];
        Timeline { rows, zone: Tz::Europe__London, now: "2026-12-24T08:15:00Z".parse().unwrap(), cursor: cursor.parse().unwrap(), whole_day }.svg()
    }

    #[test]
    fn the_present_time_has_one_line() {
        let svg = picture("2026-12-24T08:15:00Z", true);
        assert!(svg.starts_with("<svg ") && svg.ends_with("</svg>") && !svg.contains("NaN"));
        assert!(svg.contains("class=\"nowline\" x1=\"404\"") && !svg.contains("class=\"atline\""), "{svg}");
        for part in ["Thursday, December 24, 2026", ">08:15<", ">13:45<", ">22:15<", ">-1<", "London &lt;&amp;&gt;", ">GMT+5:30<", ">+5h 30m<", ">-10 hrs<", ">Local<", ">6:12<", ">—<", ">Work<"] {
            assert!(svg.contains(part), "{part}");
        }
        assert_eq!((svg.matches("class=\"arc\"").count(), svg.matches(">Local<").count()), (6, 1));
        // One midnight in each row.
        assert_eq!(svg.matches("class=\"week start-text\"").count(), 3);
    }

    #[test]
    fn the_cursor_has_its_own_line_and_times() {
        let svg = picture("2026-12-24T11:00:00Z", false);
        assert!(svg.contains("class=\"atline\" x1=\"396\"") && svg.contains("class=\"nowline\" x1=\"308\""), "{svg}");
        for part in [">8:15 AM<", ">11:00 AM<", ">4:30 PM<", ">1:00 AM<"] {
            assert!(svg.contains(part), "{part}");
        }
        assert!(!picture("2026-12-27T11:00:00Z", true).contains("nowline\""), "now is out of sight");
    }

    #[test]
    fn a_label_finds_its_place() {
        assert_eq!(beside(100.0, None, 30.0, 0.0, 500.0), (104.0, false));
        assert_eq!(beside(100.0, Some(110.0), 30.0, 0.0, 500.0), (96.0, true));
        assert_eq!(beside(490.0, None, 30.0, 0.0, 500.0), (486.0, true));
        assert_eq!(beside(100.0, None, 30.0, 200.0, 210.0), (200.0, false));
    }
}
