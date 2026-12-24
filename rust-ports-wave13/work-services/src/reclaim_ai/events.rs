//! Reclaim calendar events: which to show, how to name them, and what can be done with them.
use crate::shared::{self, plain};
use chrono::{DateTime, Duration, Local, NaiveTime};
use serde_json::{json, Value};
use std::collections::HashSet;
use tezbar_port_kit::{ui, web};

pub const APP: &str = "https://app.reclaim.ai";

/// Something the user can do with an event. The verb is "open" with a link, or "plan" with the
/// planner path and what to say afterwards.
pub struct Step {
    pub title: &'static str,
    pub verb: &'static str,
    pub data: Value,
}

pub fn plan(path: String, done: &str) -> Value {
    json!({"path": path, "done": done})
}

fn base32(text: &str) -> Option<Vec<u8>> {
    let mut bytes = vec![];
    let (mut held, mut bits) = (0u32, 0);
    for c in text.chars() {
        held = ((held << 5) | c.to_digit(32)?) & 0xfff;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            bytes.push((held >> bits) as u8);
        }
    }
    Some(bytes)
}

fn own_id(event: &Value) -> &str {
    event["recurringEventId"].as_str().unwrap_or_else(|| ui::text(event, "eventId"))
}

/// Reclaim copies events between calendars. A copy names the original inside its own id.
pub fn original_of(event: &Value) -> Option<String> {
    let id = own_id(event);
    // Upper case letters are no digits here, unlike in `to_digit`.
    if id.chars().any(|c| c.is_ascii_uppercase()) {
        return None;
    }
    let bytes = base32(id)?;
    let bytes = bytes.strip_prefix(b"\0").unwrap_or(&bytes);
    let rest = bytes.strip_prefix(b"reclaim-personal-sync:")?;
    let text = String::from_utf8_lossy(rest);
    let original = text.split(':').next().unwrap_or_default().trim_end_matches('\0');
    (!original.is_empty()).then(|| original.to_owned())
}

/// Drops a copy when its original is in the list as well.
pub fn without_copies(events: Vec<Value>) -> Vec<Value> {
    let known: HashSet<String> = events
        .iter()
        .flat_map(|e| [ui::text(e, "eventId"), ui::text(e, "recurringEventId")])
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .collect();
    events
        .into_iter()
        .filter(|event| original_of(event).is_none_or(|original| !known.contains(&original)))
        .collect()
}

pub struct Span {
    pub start: DateTime<Local>,
    pub end: DateTime<Local>,
}

/// The times of an event, unless they are missing or it fills whole days.
pub fn span(event: &Value) -> Option<Span> {
    let start = shared::local(ui::text(event, "eventStart"))?;
    let end = shared::local(ui::text(event, "eventEnd"))?;
    (end - start < Duration::hours(24)).then_some(Span { start, end })
}

pub fn is_now(span: &Span, now: DateTime<Local>) -> bool {
    span.start <= now && now < span.end
}

pub fn sections(events: &[Value], now: DateTime<Local>) -> Vec<(&'static str, Vec<&Value>)> {
    let today = now.date_naive();
    let (mut current, mut later, mut earlier, mut tomorrow) = (vec![], vec![], vec![], vec![]);
    for event in events {
        let Some(span) = span(event) else { continue };
        if is_now(&span, now) {
            current.push(event);
        } else if span.start > now && span.start.date_naive() == today {
            later.push(event);
        } else if span.end <= now && span.end.date_naive() == today && span.end.time() != NaiveTime::MIN {
            earlier.push(event);
        } else if today.succ_opt() == Some(span.start.date_naive()) {
            tomorrow.push(event);
        }
    }
    let mut all = vec![
        ("Now", current),
        ("Today", later),
        ("Earlier today", earlier),
        ("Tomorrow", tomorrow),
    ];
    all.retain(|(_, events)| !events.is_empty());
    for (_, events) in &mut all {
        events.sort_by_key(|event| shared::local(ui::text(event, "eventStart")));
    }
    all
}

/// The title without the marks Reclaim puts in front of it.
pub fn title(event: &Value) -> String {
    let own = ui::text(&event["sourceDetails"], "title");
    let raw = if own.is_empty() { ui::text(event, "title") } else { own };
    let text = ["🆓", "🛡", "🔒", "✅", "⚠"]
        .iter()
        .find_map(|mark| raw.strip_prefix(mark))
        .map_or(raw, |rest| rest.trim_start_matches('\u{fe0f}'));
    let text = ui::clean_line(text, 300);
    if text.is_empty() {
        "Untitled event".into()
    } else {
        text
    }
}

pub fn clock(at: DateTime<Local>, day_clock: bool) -> String {
    at.format(if day_clock { "%H:%M" } else { "%-I:%M %p" }).to_string()
}

/// "in 5m", "in 2h", "10m ago".
pub fn distance(at: DateTime<Local>, now: DateTime<Local>) -> String {
    let seconds = (at - now).num_seconds();
    let minutes = (seconds.abs() + 30) / 60;
    let amount = match minutes {
        0 => return "now".into(),
        1..=59 => format!("{minutes}m"),
        60..=1439 => format!("{}h", (minutes + 30) / 60),
        _ => format!("{}d", (minutes + 720) / 1440),
    };
    if seconds > 0 {
        format!("in {amount}")
    } else {
        format!("{amount} ago")
    }
}

pub fn steps(event: &Value, user: &Value, habits: &[Value], api: &str, now: DateTime<Local>) -> Vec<Step> {
    let assist = &event["assist"];
    let id = |key: &str| shared::segment(&plain(&assist[key]));
    let (task, habit, series) = (id("taskId"), id("dailyHabitId"), id("seriesLineageId"));
    let active = shared::local(ui::text(event, "eventStart"))
        .zip(shared::local(ui::text(event, "eventEnd")))
        .is_some_and(|(start, end)| is_now(&Span { start, end }, now));
    // With this setting Reclaim moves work that was not started, so a current event can still
    // be waiting for its start. A smart habit can opt out.
    let moves = user["features"]["assistSettings"]["rescheduleUnstarted"] == true
        && !habits
            .iter()
            .find(|h| !series.is_empty() && plain(&h["lineageId"]) == plain(&assist["seriesLineageId"]))
            .is_some_and(|h| h["activeSeries"]["rescheduleUnstartedOverride"] == false);
    let running = active && (!moves || assist["manuallyStarted"] == true);

    let mut steps = vec![];
    if let Some(link) = web::safe_link(ui::text(event, "onlineMeetingUrl")) {
        steps.push(Step { title: "Join Meeting", verb: "open", data: json!(link) });
    }
    let mut control = |running: bool, path: &dyn Fn(&str) -> String, what: &str| {
        let mut add = |title: &'static str, verb: &str, done: &str| {
            steps.push(Step { title, verb: "plan", data: plan(path(verb), &format!("{what} {done}")) });
        };
        if running {
            add("Restart", "restart", "restarted");
            add("Stop", "stop", "stopped");
        } else {
            add("Start", "start", "started");
        }
    };
    let kind = match ui::text(assist, "eventType") {
        "TASK_ASSIGNMENT" if !task.is_empty() => {
            control(running, &|verb| format!("/planner/{verb}/task/{task}"), "Task");
            Some(("task", &task))
        }
        "HABIT_ASSIGNMENT" if !habit.is_empty() => {
            control(active, &|verb| format!("/planner/{verb}/habit/{habit}"), "Habit");
            Some(("habit", &habit))
        }
        "SMART_HABIT" if !series.is_empty() => {
            // Starting a running smart habit again is how the service restarts it.
            let path = |verb: &str| {
                let verb = if verb == "restart" { "start" } else { verb };
                format!("/smart-habits/planner/{series}/{verb}")
            };
            control(running, &path, "Habit");
            Some(("smart-habit", &series))
        }
        "ONE_ON_ONE_ASSIGNMENT" => Some(("one-on-one", &habit)),
        "SMART_MEETING" => Some(("smart-meeting", &series)),
        _ => None,
    };
    if let Some((kind, id)) = kind {
        let event_id = shared::segment(ui::text(event, "eventId"));
        let link = format!("{APP}/planner?eventId={event_id}&type={kind}&assignmentId={id}");
        steps.push(Step { title: "Open in Planner", verb: "open", data: json!(link) });
    }
    let key = shared::segment(ui::text(event, "key"));
    if !key.is_empty() {
        let link = format!("{api}/events/view/{key}");
        steps.push(Step { title: "Open in Calendar", verb: "open", data: json!(link) });
    }
    steps
}

/// Meetings the user has not accepted, and travel and break blocks, are left out of the menu.
pub fn in_menu(event: &Value, show_declined: bool) -> bool {
    let declined = matches!(ui::text(event, "rsvpStatus"), "Declined" | "NotResponded");
    let buffer = matches!(ui::text(event, "reclaimEventType"), "CONF_BUFFER" | "TRAVEL_BUFFER");
    !buffer && (show_declined || !declined)
}

/// The event for the menu title: what Reclaim calls next, or with `prefer_now` one that
/// started in the last five minutes.
pub fn headline<'a>(
    events: &'a [Value],
    next: Option<&'a Value>,
    prefer_now: bool,
    now: DateTime<Local>,
) -> Option<&'a Value> {
    let next = next.map(|event| {
        original_of(event)
            .and_then(|id| events.iter().find(|e| e["eventId"] == id.as_str()))
            .unwrap_or(event)
    });
    if !prefer_now {
        return next;
    }
    let current: Vec<(&Value, Span)> = events
        .iter()
        .filter_map(|e| span(e).map(|s| (e, s)))
        .filter(|(_, s)| is_now(s, now))
        .collect();
    current
        .iter()
        .find(|(_, s)| now - s.start <= Duration::minutes(5))
        .map(|(e, _)| *e)
        .or(next)
        .or_else(|| current.first().map(|(e, _)| *e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn encode(text: &str) -> String {
        const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuv";
        let bits: Vec<u8> = text.bytes().flat_map(|b| (0..8).rev().map(move |i| b >> i & 1)).collect();
        bits.chunks(5)
            .map(|c| {
                let value = (0..5).fold(0, |v, i| v << 1 | c.get(i).copied().unwrap_or(0));
                DIGITS[usize::from(value)] as char
            })
            .collect()
    }

    fn noon() -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 3, 5, 12, 0, 0).unwrap()
    }

    fn event(id: &str, from: i64, to: i64) -> Value {
        json!({"eventId": id, "title": id, "key": format!("1/{id}"),
               "eventStart": shared::iso(noon() + Duration::minutes(from)),
               "eventEnd": shared::iso(noon() + Duration::minutes(to))})
    }

    #[test]
    fn copies_hide_behind_their_original() {
        let copy = json!({"eventId": encode("\0reclaim-personal-sync:abc_20260625T200000Z")});
        assert_eq!(original_of(&copy).as_deref(), Some("abc_20260625T200000Z"));
        let original = json!({"eventId": "abc_20260625T200000Z", "recurringEventId": "abc"});
        assert_eq!(without_copies(vec![copy.clone(), original]).len(), 1);
        // Alone, the copy is the only trace of the meeting.
        assert_eq!(without_copies(vec![copy]).len(), 1);
        for id in ["", "zzz", "встреча", "ABC", "0", "abc123"] {
            assert_eq!(original_of(&json!({"eventId": id})), None, "{id}");
        }
        assert_eq!(original_of(&Value::Null), None);
    }

    #[test]
    fn events_fall_into_the_right_section() {
        let events = [
            event("tomorrow", 20 * 60, 21 * 60),
            event("later", 60, 90),
            event("now", -10, 10),
            event("earlier", -120, -60),
            event("overnight", -13 * 60, -11 * 60),
            event("yesterday", -16 * 60, -15 * 60),
            event("all day", -12 * 60, 12 * 60),
            event("ended now", -30, 0),
            event("far", 40 * 60, 41 * 60),
            json!({"eventStart": "soon"}),
        ];
        let found: Vec<(&str, Vec<&str>)> = sections(&events, noon())
            .into_iter()
            .map(|(title, events)| (title, events.iter().map(|e| ui::text(e, "eventId")).collect()))
            .collect();
        assert_eq!(
            found,
            [
                ("Now", vec!["now"]),
                ("Today", vec!["later"]),
                ("Earlier today", vec!["overnight", "earlier", "ended now"]),
                ("Tomorrow", vec!["tomorrow"]),
            ]
        );
    }

    #[test]
    fn titles_lose_their_marks_only() {
        for (raw, text) in [
            ("🛡️ Focus", "Focus"),
            ("🔒 Отчёт", "Отчёт"),
            ("⚠️Deep work", "Deep work"),
            ("🎉 Party", "🎉 Party"),
            ("", "Untitled event"),
        ] {
            assert_eq!(title(&json!({"title": raw})), text);
        }
        assert_eq!(title(&json!({"title": "Busy", "sourceDetails": {"title": "1:1"}})), "1:1");
    }

    #[test]
    fn distances_are_short() {
        for (minutes, text) in [(0, "now"), (5, "in 5m"), (-5, "5m ago"), (60, "in 1h"), (150, "in 3h"), (2880, "in 2d")] {
            assert_eq!(distance(noon() + Duration::minutes(minutes), noon()), text);
        }
    }

    fn offered(event: &Value, user: &Value, habits: &[Value]) -> Vec<&'static str> {
        steps(event, user, habits, "https://api.example/api", noon()).iter().map(|s| s.title).collect()
    }

    #[test]
    fn start_and_stop_follow_the_state() {
        let moves = json!({"features": {"assistSettings": {"rescheduleUnstarted": true}}});
        let mut later = event("e", 60, 90);
        later["assist"] = json!({"eventType": "TASK_ASSIGNMENT", "taskId": 7});
        assert_eq!(offered(&later, &Value::Null, &[]), ["Start", "Open in Planner", "Open in Calendar"]);
        let mut now = event("e", -10, 10);
        now["assist"] = later["assist"].clone();
        assert_eq!(offered(&now, &Value::Null, &[]), ["Restart", "Stop", "Open in Planner", "Open in Calendar"]);
        assert_eq!(offered(&now, &moves, &[])[0], "Start");
        now["assist"]["manuallyStarted"] = json!(true);
        assert_eq!(offered(&now, &moves, &[])[0], "Restart");

        now["assist"] = json!({"eventType": "SMART_HABIT", "seriesLineageId": 3});
        assert_eq!(offered(&now, &moves, &[])[0], "Start");
        let fixed = [json!({"lineageId": 3, "activeSeries": {"rescheduleUnstartedOverride": false}})];
        assert_eq!(offered(&now, &moves, &fixed)[..2], ["Restart", "Stop"]);
        let restart = &steps(&now, &moves, &fixed, "x", noon())[0];
        assert_eq!(restart.data["path"], "/smart-habits/planner/3/start");

        now["assist"] = json!({"eventType": "HABIT_ASSIGNMENT", "dailyHabitId": "4"});
        assert_eq!(steps(&now, &moves, &[], "x", noon())[1].data["path"], "/planner/stop/habit/4");
        assert_eq!(offered(&event("plain", 0, 5), &moves, &[]), ["Open in Calendar"]);
    }

    #[test]
    fn the_menu_title_prefers_a_fresh_start_when_asked() {
        let events = [event("long", -60, 60), event("fresh", -3, 30), event("next", 30, 60)];
        let next = Some(&events[2]);
        let name = |e: Option<&Value>| e.map(|e| ui::text(e, "eventId").to_owned());
        assert_eq!(name(headline(&events, next, false, noon())).as_deref(), Some("next"));
        assert_eq!(name(headline(&events, next, true, noon())).as_deref(), Some("fresh"));
        assert_eq!(name(headline(&events[..1], None, true, noon())).as_deref(), Some("long"));
        assert_eq!(name(headline(&events[..1], None, false, noon())), None);
        let copy = json!({"eventId": encode("\0reclaim-personal-sync:next")});
        assert_eq!(name(headline(&events, Some(&copy), false, noon())).as_deref(), Some("next"));
    }

    #[test]
    fn declined_meetings_and_buffers_stay_out_of_the_menu() {
        assert!(!in_menu(&json!({"rsvpStatus": "Declined"}), false));
        assert!(in_menu(&json!({"rsvpStatus": "Declined"}), true));
        assert!(!in_menu(&json!({"reclaimEventType": "TRAVEL_BUFFER"}), true));
        assert!(in_menu(&json!({}), false));
    }
}
