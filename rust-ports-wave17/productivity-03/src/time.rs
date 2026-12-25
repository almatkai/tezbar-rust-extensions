//! Time: a large clock that the app redraws every second.
use chrono::{DateTime, Local, TimeZone};
use serde_json::{json, Value};
use std::fmt::Display;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

fn face<Tz: TimeZone>(now: DateTime<Tz>) -> String
where
    Tz::Offset: Display,
{
    now.format("%H:%M:%S").to_string()
}

pub async fn handle(_ctx: &ExtensionContext, _command: &str, op: &str, _payload: &Value, state: &mut Value) -> CoreResult {
    let face = face(Local::now());
    let same = op == "extension:refresh-session" && state["shown"] == face.as_str();
    if op == "extension:dispose-session" || same {
        return Ok(sdk::unchanged());
    }
    *state = json!({"shown": face});
    let root = ui::node("Detail", json!({"markdown": format!("# {face}")}), vec![]);
    Ok(ui::View::default().finish(state, "Time", root))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{FixedOffset, Utc};

    #[test]
    fn the_clock_has_24_hours_and_leading_zeros() {
        let morning = DateTime::<Utc>::from_timestamp(5 * 60 + 7, 0).unwrap();
        assert_eq!(face(morning), "00:05:07");
        assert_eq!(face(morning.with_timezone(&FixedOffset::west_opt(3600).unwrap())), "23:05:07");
    }
}
