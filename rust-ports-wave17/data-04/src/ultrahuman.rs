//! Health data of an Ultrahuman ring: the scores of a day, and the last night in detail.
//! Documentation: https://www.ultrahuman.com/developers/api/
use crate::kit::{self, array, number, text, App, After, Fault, Page, Row, View};
use chrono::{Days, Local};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const ADDRESS: &str = "https://partner.ultrahuman.com/api/v1/partner/daily_metrics";
const KEYS: (&str, &str) = ("Get an API Key", "https://www.ultrahuman.com/developers/api/");

/// The measurements of a day by their type, from the documented answer or the older one.
fn day(answer: &Value, date: &str) -> Vec<Value> {
    let data = &answer["data"];
    let list = [&data["metrics"][date], &data["metric_data"]].into_iter().find(|list| list.is_array());
    list.map(array).unwrap_or_default().iter().filter(|metric| metric["object"].is_object()).cloned().collect()
}

fn metric<'a>(day: &'a [Value], kind: &str) -> &'a Value {
    day.iter().find(|metric| text(metric, "type").eq_ignore_ascii_case(kind)).map_or(&Value::Null, |metric| &metric["object"])
}

fn whole(value: f64) -> String {
    // No measurement is anywhere near a number that would not fit.
    format!("{:.0}", value.round() + 0.0)
}

fn grouped(value: f64) -> String {
    let digits = whole(value.max(0.0));
    let mut out = String::new();
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

fn score(value: f64) -> (&'static str, &'static str) {
    match value.round() {
        80.0.. => ("Optimal", "green"),
        60.0.. => ("Good", "yellow"),
        _ => ("Needs Attention", "red"),
    }
}

fn state_color(state: &str) -> &'static str {
    match state.to_lowercase().as_str() {
        "optimal" => "green",
        "good" | "elevated" => "yellow",
        "needs attention" | "warning" | "poor" => "red",
        _ => "secondaryText",
    }
}

fn since(seconds: f64) -> String {
    // The largest number of seconds that is still a time of chrono.
    if !(0.0..8e12).contains(&seconds) {
        return String::new();
    }
    chrono::DateTime::from_timestamp(seconds as i64, 0).map(|at| kit::ago(&at.to_rfc3339())).unwrap_or_default()
}

/// A line of a list: name, value and tag with its colour.
type Line = (String, String, Option<(String, String)>);

fn line(title: &str, value: String, tag: Option<(&str, &str)>) -> Line {
    let value = if value.is_empty() { "No data".into() } else { value };
    (title.into(), value, tag.map(|(text, color)| (text.into(), color.into())))
}

fn sleep_score(day: &[Value]) -> Option<f64> {
    let sleep = metric(day, "sleep");
    number(&sleep["score_trend"]["day_avg"]).or_else(|| number(&sleep["score"])).or_else(|| number(&metric(day, "sleep_score")["value"]))
}

fn summary(day: &[Value]) -> Vec<Line> {
    let scored = |title, value: Option<f64>| match value {
        Some(value) => line(title, whole(value), Some(score(value))),
        None => line(title, String::new(), None),
    };
    let heart = metric(day, "hr");
    let newest = array(&heart["values"]).iter().filter_map(|value| number(&value["timestamp"])).reduce(f64::max);
    let ago = newest.map(since).unwrap_or_default();
    vec![
        scored("Recovery", number(&metric(day, "recovery_index")["value"])),
        scored("Sleep", sleep_score(day)),
        scored("Movement", number(&metric(day, "movement_index")["value"])),
        line("Heart Rate", number(&heart["last_reading"]).map(|bpm| format!("{} BPM", whole(bpm))).unwrap_or_default(), (!ago.is_empty()).then_some((ago.as_str(), "secondaryText"))),
        line("Steps", number(&metric(day, "steps")["total"]).map(|steps| format!("{} steps", grouped(steps))).unwrap_or_default(), None),
    ]
}

/// The nine values about a night: name, words in the title of the service, and where the same value
/// stands when the summary of the night leaves it out.
const NIGHT: [(&str, &[&str], &str); 9] = [
    ("Sleep Efficiency", &["efficiency"], "sleep_efficiency"),
    ("Temperature", &["temp"], "temperature_deviation"),
    ("Restfulness", &["restful"], ""),
    ("Consistency", &["consistency"], ""),
    ("Total Sleep", &["total", "time in bed"], "total_sleep"),
    ("HR Drop", &["hr drop", "heart rate drop"], "hr_drop"),
    ("Timing", &["timing", "bedtime"], ""),
    ("Restoration Time", &["restoration", "recovery", "restorative"], "restorative_sleep"),
    ("SpO2", &["spo2"], ""),
];

/// A value with the unit the service gives.
fn measured(object: &Value) -> String {
    let shown = text(object, "display_text");
    if !shown.is_empty() {
        return shown.into();
    }
    let Some(value) = number(&object["value"]) else { return String::new() };
    let number = if value.fract() == 0.0 { whole(value) } else { format!("{value:.1}") };
    match text(object, "unit") {
        "%" => format!("{number}%"),
        "" | "score" => number,
        unit => format!("{number} {unit}"),
    }
}

fn night(day: &[Value]) -> Vec<Line> {
    let sleep = metric(day, "sleep");
    let sleep = if sleep["details"].is_object() { &sleep["details"] } else { sleep };
    // The first name that fits decides, so "Total Sleep Efficiency" is an efficiency.
    let place = |title: &str| NIGHT.iter().position(|(_, words, _)| words.iter().any(|word| title.contains(word)));
    let found = |at: usize| array(&sleep["summary"]).iter().rev().find(|entry| place(&text(entry, "title").to_lowercase()) == Some(at));
    NIGHT
        .iter()
        .enumerate()
        .map(|(at, (title, _, other))| {
            if *title == "SpO2" {
                if let Some(value) = number(&sleep["spo2"]["value"]).or_else(|| number(&metric(day, "spo2")["avg"])) {
                    let state = text(&sleep["spo2"], "state");
                    return line(title, format!("{}%", whole(value)), Some((state, state_color(state))).filter(|(state, _)| !state.is_empty()));
                }
            }
            if let Some(entry) = found(at) {
                let state = text(entry, "state");
                let name = Some(text(entry, "state_title")).filter(|name| !name.is_empty()).unwrap_or(state);
                let value = number(&entry["score"]).map(whole).unwrap_or_default();
                return line(title, value, Some((name, state_color(state))).filter(|(name, _)| !name.is_empty()));
            }
            line(title, measured(metric(day, other)), None)
        })
        .collect()
}

fn stages(day: &[Value]) -> Vec<Line> {
    let sleep = metric(day, "sleep");
    let listed = [&sleep["sleep_stages"], &sleep["details"]["sleep_stages"]].into_iter().find(|list| !array(list).is_empty());
    let share = |stage: &Value| number(&stage["percentage"]).map(|share| format!("{}%", whole(share)));
    let entry = |title: &str, time: &str, share: Option<String>| (title.to_owned(), time.to_owned(), share.map(|share| (share, "secondaryText".to_owned())));
    match listed {
        Some(list) => array(list)
            .iter()
            .take(20)
            .map(|stage| {
                let time = Some(text(stage, "stage_time_text")).filter(|time| !time.is_empty()).unwrap_or_else(|| text(metric(day, text(stage, "type")), "display_text"));
                entry(text(stage, "title"), time, share(stage))
            })
            .collect(),
        None => ["deep_sleep", "light_sleep", "rem_sleep"]
            .iter()
            .map(|kind| metric(day, kind))
            .filter(|stage| stage.is_object())
            .map(|stage| entry(text(stage, "title"), text(stage, "display_text"), share(stage)))
            .collect(),
    }
}

fn duration(day: &[Value], kind: &str) -> String {
    let sleep = metric(day, "sleep");
    let quick = [&sleep["quick_metrics"], &sleep["details"]["quick_metrics"]].into_iter().flat_map(array).find(|quick| quick["type"] == kind);
    let shown = quick.map_or("", |quick| text(quick, "display_text"));
    if shown.is_empty() { text(metric(day, kind), "display_text").into() } else { shown.into() }
}

fn icon(title: &str) -> Value {
    json!(match title {
        "Recovery" => "raycast-checkmark",
        "Sleep" | "Sleep Score" | "Time in Bed" => "🌙",
        "Movement" => "raycast-person",
        "Heart Rate" | "HR Drop" => "♥",
        "Steps" => "👣",
        "Temperature" => "🌡",
        "Consistency" => "raycast-calendar",
        "Total Sleep" | "Timing" | "Actual Sleep Time" => "raycast-clock",
        "Restfulness" => "raycast-star",
        "Restoration Time" => "raycast-bolt",
        _ => "●",
    })
}

struct Ultrahuman<'a> {
    command: &'a str,
}

impl App for Ultrahuman<'_> {
    fn home(&self, payload: &Value) -> Value {
        let preferences = &payload["preferences"];
        json!({"server": true, "local": true, "email": text(preferences, "email").trim(), "key": text(preferences, "apiKey").trim()})
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let (email, key) = (text(screen, "email").to_owned(), text(screen, "key").to_owned());
        if key.is_empty() {
            return Err(Fault::setup("API Key Missing", "Create a personal API token in Ultrahuman's developer portal and enter it in the settings.", Some(KEYS)));
        }
        let today = Local::now().date_naive();
        let date = if self.command == "ultrahuman-summary-yesterday" { today.checked_sub_days(Days::new(1)).unwrap_or(today) } else { today };
        let date = date.format("%Y-%m-%d").to_string();
        let mut pairs = vec![("date", date.as_str())];
        if !email.is_empty() {
            pairs.push(("email", email.as_str()));
        }
        let address = kit::address(ADDRESS, &pairs);
        let reply = kit::read(|| web::Request::get(&address).header("Authorization", &key)).await?;
        match reply.status {
            401 | 403 => return Err(Fault::setup("Unauthorized", "Ultrahuman did not accept the API key. Check it in the settings.", Some(KEYS))),
            404 if !email.is_empty() => {
                return Err(Fault::setup("No Shared Data", "Ultrahuman has no data of this email address that is shared with you. For your own data leave the email address in the settings empty.", None));
            }
            _ => {}
        }
        let answer = kit::judge(reply, "Ultrahuman")?;
        screen["day"] = json!(day(&answer, &date));
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let day = array(&screen["day"]);
        let (title, sections) = match self.command {
            "ultrahuman-sleep" => {
                let total = sleep_score(day).map_or_else(|| line("Sleep Score", String::new(), None), |value| line("Sleep Score", whole(value), Some(score(value))));
                let times = vec![line("Time in Bed", duration(day, "time_in_bed"), None), line("Actual Sleep Time", duration(day, "total_sleep"), None)];
                ("Sleep", vec![("Sleep Score", vec![total]), ("Sleep Metrics", night(day)), ("Sleep Stages", stages(day)), ("Sleep Duration", times)])
            }
            "ultrahuman-summary-yesterday" => ("Yesterday", vec![("Yesterday's Health Metrics", summary(day))]),
            _ => ("Today", vec![("Today's Metrics", summary(day))]),
        };
        let again = kit::refresh(view);
        let mut rows = vec![];
        let query = text(screen, "query");
        if !day.is_empty() {
            for (heading, lines) in sections {
                for (title, value, tag) in lines.into_iter().filter(|(title, ..)| kit::matches(query, title)) {
                    let id = format!("{heading}/{title}");
                    let copy = kit::copy(view, "Copy Value", &value, "Copied the value");
                    let accessories = tag.map(|(text, color)| kit::tag(ui::clean_line(&text, 60), &color)).into_iter().collect();
                    rows.push((heading.to_owned(), Row { id: &id, title: &title, subtitle: &value, icon: icon(&title), accessories, actions: vec![again.clone(), copy] }.build()));
                }
            }
        }
        let mut children = kit::sections(rows);
        if children.is_empty() {
            children.push(kit::nothing(screen, "No Data Yet", "Ultrahuman has nothing for this day. Sync the ring with the app on your phone, then refresh.", &[again]));
        }
        Page::new(title, kit::searchable(screen, "Search metrics", false, children))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Ultrahuman { command }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_shapes_of_the_answer_are_read() {
        let entry = json!({"type": "Recovery_Index", "object": {"value": 77.4}});
        for answer in [json!({"data": {"metrics": {"2026-01-02": [entry]}}}), json!({"data": {"metric_data": [entry, {"type": "x"}, 7]}})] {
            let day = day(&answer, "2026-01-02");
            assert_eq!(day.len(), 1);
            assert_eq!(summary(&day)[0], line("Recovery", "77".into(), Some(("Good", "yellow"))));
        }
        for nothing in [json!(null), json!([]), json!({"data": {"metrics": {"2026-01-01": [entry]}}}), json!({"data": 5})] {
            assert!(day(&nothing, "2026-01-02").is_empty());
        }
    }

    #[test]
    fn a_day_becomes_lines() {
        let day = [
            json!({"type": "hr", "object": {"last_reading": 63, "values": [{"timestamp": 1}, {"timestamp": chrono::Utc::now().timestamp() - 7300}, {"timestamp": "x"}]}}),
            json!({"type": "steps", "object": {"total": 1234567.0}}),
            json!({"type": "sleep", "object": {"score": 59.5}}),
        ];
        let lines = summary(&day);
        assert_eq!(lines[0], line("Recovery", String::new(), None));
        assert_eq!(lines[1], line("Sleep", "60".into(), Some(("Good", "yellow"))));
        assert_eq!(lines[3], line("Heart Rate", "63 BPM".into(), Some(("2h ago", "secondaryText"))));
        assert_eq!(lines[4].1, "1,234,567 steps");
        assert_eq!((score(79.6).0, score(12.0).0, grouped(0.0), since(-1.0), since(1e300)), ("Optimal", "Needs Attention", "0".into(), String::new(), String::new()));
    }

    #[test]
    fn a_night_comes_from_the_summary_or_from_single_values() {
        let day = [
            json!({"type": "sleep", "object": {"score_trend": {"day_avg": 81.2}, "details": {
                "summary": [{"title": "Sleep Efficiency", "score": 96, "state": "optimal", "state_title": "Best"}, {"title": "Total Sleep", "score": 70.6, "state": "warning"}],
                "sleep_stages": [{"title": "Deep Sleep", "type": "deep_sleep", "percentage": 13.19}],
                "quick_metrics": [{"type": "total_sleep", "display_text": "7h 5m"}],
            }}}),
            json!({"type": "deep_sleep", "object": {"title": "Deep Sleep", "display_text": "56m"}}),
            json!({"type": "time_in_bed", "object": {"display_text": "8h 0m"}}),
            json!({"type": "temperature_deviation", "object": {"value": -0.2, "unit": "°C"}}),
            json!({"type": "spo2", "object": {"avg": 97.5}}),
        ];
        let lines = night(&day);
        assert_eq!(lines[0], line("Sleep Efficiency", "96".into(), Some(("Best", "green"))));
        assert_eq!(lines[1], line("Temperature", "-0.2 °C".into(), None));
        assert_eq!(lines[2], line("Restfulness", String::new(), None));
        assert_eq!(lines[4], line("Total Sleep", "71".into(), Some(("warning", "red"))));
        assert_eq!(lines[8].1, "98%");
        assert_eq!(stages(&day), [("Deep Sleep".into(), "56m".into(), Some(("13%".into(), "secondaryText".into())))]);
        assert_eq!((duration(&day, "time_in_bed"), duration(&day, "total_sleep"), sleep_score(&day)), ("8h 0m".into(), "7h 5m".into(), Some(81.2)));
        assert_eq!(stages(&day[1..2])[0].1, "56m");
    }
}
