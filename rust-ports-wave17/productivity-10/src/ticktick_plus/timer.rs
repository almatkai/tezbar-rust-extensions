//! The focus timer: 25 minutes of work, then 5 minutes off, or 15 after every fourth session.
//!
//! The state is a small object in a store, so the timer goes on while no window is open. All times
//! are milliseconds. A finished session is handed to TickTick by whoever moves the timer on; moving
//! on happens in one step of the store, so it is handed over once.
use crate::kit::text;
use chrono::{DateTime, Local};
use serde_json::{json, Value};

/// Phase, title, color, minutes.
pub const PHASES: [(&str, &str, &str, i64); 3] = [("work", "🍅 Focus", "red", 25), ("short_break", "☕ Short Break", "green", 5), ("long_break", "🌿 Long Break", "#3b82f6", 15)];

pub fn phase(state: &Value) -> (&'static str, &'static str, &'static str, i64) {
    PHASES.into_iter().find(|(phase, ..)| *phase == text(state, "phase")).unwrap_or(("idle", "Ready to Focus", "secondarytext", 25))
}

pub fn running(state: &Value) -> bool {
    state["ends"].as_i64().is_some() && phase(state).0 != "idle"
}

pub fn sessions(state: &Value) -> i64 {
    state["sessions"].as_i64().unwrap_or(0).clamp(0, 100_000)
}

/// Seconds until the phase is over.
pub fn remaining(state: &Value, now: i64) -> i64 {
    let (_, _, _, minutes) = phase(state);
    let whole = minutes * 60;
    match state["ends"].as_i64() {
        Some(ends) if running(state) => ((ends.saturating_sub(now)).saturating_add(999) / 1000).clamp(0, whole),
        _ if phase(state).0 == "idle" => whole,
        _ => state["left"].as_i64().unwrap_or(whole).clamp(0, whole),
    }
}

pub fn clock(seconds: i64) -> String {
    format!("{:02}:{:02}", seconds / 60, seconds % 60)
}

fn begin(state: &mut Value, name: &str, now: i64) {
    state["phase"] = json!(name);
    let (_, _, _, minutes) = phase(state);
    state["ends"] = json!(now.saturating_add(minutes * 60_000));
    state["started"] = json!(now);
    state["paused"] = json!(0);
    state["saved"] = Value::Null;
}

/// What comes after the current phase, and counts a session of work.
fn next(state: &mut Value) -> &'static str {
    if phase(state).0 != "work" {
        return "work";
    }
    let count = sessions(state) + 1;
    state["sessions"] = json!(count);
    if count % 4 == 0 { "long_break" } else { "short_break" }
}

/// What the user does. `data` is a phase or a task.
pub fn act(state: &mut Value, verb: &str, data: &Value, now: i64) {
    match verb {
        "start" => {
            if data.is_object() {
                state["task"] = data.clone();
            }
            begin(state, data.as_str().unwrap_or("work"), now);
        }
        "pause" if running(state) => {
            state["left"] = json!(remaining(state, now));
            state["ends"] = Value::Null;
            state["halted"] = json!(now);
        }
        "resume" if !running(state) && phase(state).0 != "idle" => {
            let halted = now.saturating_sub(state["halted"].as_i64().unwrap_or(now));
            state["paused"] = json!(state["paused"].as_i64().unwrap_or(0).saturating_add(halted));
            // A phase that was skipped to has not begun yet.
            if state["started"].is_null() {
                state["started"] = json!(now);
            }
            state["ends"] = json!(now.saturating_add(remaining(state, now) * 1000));
        }
        "skip" => {
            let next = next(state);
            state["phase"] = json!(next);
            for field in ["ends", "left", "halted", "started", "saved"] {
                state[field] = Value::Null;
            }
            state["paused"] = json!(0);
        }
        "reset" => *state = json!({}),
        _ => {}
    }
}

pub struct Finished {
    /// The session of work, as TickTick wants it.
    pub session: Option<Value>,
    pub title: &'static str,
    pub message: String,
}

/// Moves on when the time is up. Work is followed by a running break, a break by nothing.
pub fn tick(state: &mut Value, now: i64) -> Option<Finished> {
    let ends = state["ends"].as_i64().filter(|ends| *ends <= now && running(state))?;
    if phase(state).0 != "work" {
        state["phase"] = json!("idle");
        state["ends"] = Value::Null;
        return Some(Finished { session: None, title: "Break Over", message: "Ready for another focus session?".into() });
    }
    let time = |at: i64| DateTime::from_timestamp_millis(at).map(|at| at.with_timezone(&Local).format("%Y-%m-%dT%H:%M:%S%z").to_string());
    let session = state["started"].as_i64().and_then(time).zip(time(ends)).map(|(from, to)| {
        let mut session = json!({"type": 0, "startTime": from, "endTime": to, "duration": phase(state).3 * 60, "pauseDuration": state["paused"].as_i64().unwrap_or(0) / 1000});
        let task = text(&state["task"], "id");
        if !task.is_empty() {
            session["taskId"] = json!(task);
        }
        session
    });
    let title = text(&state["task"], "title");
    let message = if title.is_empty() { "Take a break.".into() } else { format!("{title}: take a break.") };
    let next = next(state);
    begin(state, next, now);
    Some(Finished { session, title: "🍅 Focus Session Done", message })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: i64 = 60_000;

    #[test]
    fn a_session_with_a_pause() {
        let mut state = json!({});
        assert_eq!((phase(&state).0, remaining(&state, 5), running(&state)), ("idle", 1500, false));
        act(&mut state, "start", &json!({"id": "t1", "title": "Report"}), 0);
        assert_eq!(clock(remaining(&state, 10 * MINUTE + 1)), "15:00");
        act(&mut state, "pause", &Value::Null, 10 * MINUTE);
        assert_eq!((remaining(&state, 99 * MINUTE), running(&state)), (900, false));
        assert!(tick(&mut state, 99 * MINUTE).is_none());
        act(&mut state, "resume", &Value::Null, 12 * MINUTE);
        assert!(tick(&mut state, 27 * MINUTE - 1).is_none());
        let done = tick(&mut state, 28 * MINUTE).unwrap();
        let session = done.session.unwrap();
        assert_eq!((&session["duration"], &session["pauseDuration"], &session["taskId"]), (&json!(1500), &json!(120), &json!("t1")));
        let time = |field: &str| DateTime::parse_from_str(text(&session, field), "%Y-%m-%dT%H:%M:%S%z").unwrap().timestamp_millis();
        assert_eq!((time("startTime"), time("endTime")), (0, 27 * MINUTE));
        assert!(done.message.contains("Report"));
        // The same session is never handed out a second time.
        assert!(tick(&mut state, 28 * MINUTE).is_none());
        assert_eq!((phase(&state).0, remaining(&state, 28 * MINUTE), sessions(&state)), ("short_break", 300, 1));
        let rest = tick(&mut state, 33 * MINUTE).unwrap();
        assert!(rest.session.is_none());
        assert_eq!((phase(&state).0, running(&state)), ("idle", false));
    }

    #[test]
    fn every_fourth_break_is_long() {
        let mut state = json!({"sessions": 3});
        act(&mut state, "start", &Value::Null, 0);
        tick(&mut state, 25 * MINUTE).unwrap();
        assert_eq!(phase(&state).0, "long_break");
        act(&mut state, "skip", &Value::Null, 26 * MINUTE);
        assert_eq!((phase(&state).0, remaining(&state, 0), running(&state), sessions(&state)), ("work", 1500, false, 4));
        // Skipping work counts, but there is nothing to hand over.
        act(&mut state, "resume", &Value::Null, 30 * MINUTE);
        act(&mut state, "skip", &Value::Null, 31 * MINUTE);
        assert_eq!((phase(&state).0, sessions(&state)), ("short_break", 5));
        act(&mut state, "resume", &Value::Null, 40 * MINUTE);
        assert_eq!(remaining(&state, 41 * MINUTE), 240);
        act(&mut state, "reset", &Value::Null, 0);
        assert_eq!(state, json!({}));
    }

    #[test]
    fn a_damaged_state_does_no_harm() {
        for odd in [json!({"phase": 5, "ends": "x"}), json!({"phase": "work", "ends": i64::MAX, "sessions": -9}), json!({"phase": "work", "ends": i64::MIN, "started": i64::MAX, "paused": i64::MAX})] {
            let mut state = odd;
            for verb in ["pause", "resume", "skip", "start", "x"] {
                assert!((0..=1500).contains(&remaining(&state, 0)));
                act(&mut state, verb, &Value::Null, i64::MAX);
                tick(&mut state, i64::MAX);
            }
        }
    }
}
