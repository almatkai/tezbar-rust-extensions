//! The time inside a MongoDB ObjectId, and the ObjectId for a time.
//! An ObjectId is 12 bytes; the first four are the seconds since 1970.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use chrono::{DateTime, Local, SecondsFormat};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

/// Title and what the row is.
type Line = (String, &'static str);

/// The seconds inside an ObjectId of 24 hexadecimal digits.
fn seconds(id: &str) -> Option<u32> {
    let id = id.trim();
    let good = id.len() == 24 && id.bytes().all(|b| b.is_ascii_hexdigit());
    good.then(|| u32::from_str_radix(&id[..8], 16).ok()).flatten()
}

fn times(id: &str) -> Result<Vec<Line>, Fault> {
    let seconds = seconds(id).ok_or_else(|| Fault::titled("Invalid ObjectId", "An ObjectId has 24 characters, only 0-9 and a-f."))?;
    let at = DateTime::from_timestamp(seconds.into(), 0).ok_or("This time cannot be shown")?;
    Ok(vec![
        (at.with_timezone(&Local).format("%a %b %d %Y %H:%M:%S GMT%z").to_string(), "Date"),
        (at.to_rfc3339_opts(SecondsFormat::Millis, true), "ISO String"),
        (seconds.to_string(), "Timestamp"),
    ])
}

fn object_id(timestamp: &str) -> Result<Vec<Line>, Fault> {
    let number = kit::leading_integer(timestamp).ok_or_else(|| Fault::titled("Invalid Timestamp", "Enter the seconds since 1970, for example 1700000000."))?;
    // Four bytes hold no more. Cutting the rest off would give the ObjectId of another time.
    let seconds = u32::try_from(number).map_err(|_| {
        let hint = if number > 0 { " This looks like milliseconds: leave out the last three digits." } else { "" };
        Fault::titled("Invalid Timestamp", format!("An ObjectId holds seconds from 0 to {}.{hint}", u32::MAX))
    })?;
    Ok(vec![(format!("{seconds:08x}{}", "0".repeat(16)), "ObjectId")])
}

struct Converter;

impl App for Converter {
    fn home(&self, payload: &Value) -> Value {
        let given = &payload["argumentValues"];
        kit::listing("lines", json!({"objectid": given["objectid"], "timestamp": given["timestamp"]}))
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let lines = if screen["timestamp"].is_string() { object_id(text(screen, "timestamp")) } else { times(text(screen, "objectid")) };
        screen["lines"] = json!(lines?);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let (found, hidden) = kit::window(screen, kit::array(&screen["lines"]).iter(), |line| format!("{} {}", line[0].as_str().unwrap_or_default(), line[1].as_str().unwrap_or_default()));
        let mut rows = vec![];
        for line in found {
            let (title, subtitle) = (line[0].as_str().unwrap_or_default(), line[1].as_str().unwrap_or_default());
            let actions = vec![kit::copy(view, "Copy", title, "Copied to clipboard")];
            rows.push(Row { id: subtitle, title, subtitle, actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            rows.push(kit::nothing(screen, "", "", &[]));
        }
        Page::new("MongoDB ObjectId", kit::searchable(screen, "Search", hidden, rows))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Converter, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_come_out_of_an_object_id() {
        // The example of the MongoDB manual.
        let lines = times(" 507f191e810c19729de860ea ").unwrap();
        assert_eq!((lines[1].0.as_str(), lines[2].0.as_str()), ("2012-10-17T20:46:22.000Z", "1350506782"));
        assert!(lines[0].0.contains("Oct 1") && lines[0].0.contains(" 2012 ") && lines[0].0.contains(" GMT"));
        assert_eq!(times("FFFFFFFF0000000000000000").unwrap()[1].0, "2106-02-07T06:28:15.000Z");
        for bad in ["", "507f191e810c19729de860e", "507f191e810c19729de860eg", "507f191e810c", "жжжжжжжжжжжж", "+07f191e810c19729de860ea"] {
            assert_eq!(times(bad).unwrap_err().title, "Invalid ObjectId", "{bad}");
        }
    }

    #[test]
    fn an_object_id_is_made_from_seconds() {
        for (raw, expected) in [("1350506782", "507f191e0000000000000000"), ("0", "000000000000000000000000"), (" 15.9 s", "0000000f0000000000000000"), ("4294967295", "ffffffff0000000000000000")] {
            assert_eq!(object_id(raw).unwrap()[0].0, expected, "{raw}");
        }
        for (raw, hint) in [("", "Enter"), ("завтра", "Enter"), ("-1", "4294967295."), ("1700000000000", "milliseconds")] {
            let fault = object_id(raw).unwrap_err();
            assert!(fault.title == "Invalid Timestamp" && fault.message.contains(hint), "{raw}: {fault:?}");
        }
    }
}
